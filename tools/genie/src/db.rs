//! A SQLite database for each extension that asks for one.
//!
//! SQL comes from extensions, so it is confined to the one file: statements
//! that reach others (`attach`, `vacuum into`) are refused, and time and size
//! are limited. Each handler is one transaction, which genie controls.

use std::{
    cell::Cell,
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicU64, Ordering::Relaxed},
    },
    time::{Duration, Instant},
};

use mlua::{Lua, MultiValue, Table, Value};
use rusqlite::{
    Connection,
    config::DbConfig,
    hooks::{AuthAction, AuthContext, Authorization},
    limits::Limit,
    types::{Value as Sql, ValueRef},
};

const MAX_ROWS: usize = 10_000;
/// Of 4 KB each: 256 MB.
const MAX_PAGES: u32 = 65_536;
/// Changing the schema may mean rewriting a whole table.
const SCHEMA_BUDGET: Duration = Duration::from_secs(5);
/// Where genie records which schema steps have run.
const STEPS: &str = "genie_schema";

#[derive(Debug, Clone)]
pub enum Place {
    /// Forgotten afterwards: for checking an extension.
    Memory,
    File(PathBuf),
}

pub struct Db {
    conn: Connection,
    writing: Cell<bool>,
    /// Set while genie's own statements are prepared.
    trusted: Arc<AtomicBool>,
    /// When to give up, in milliseconds since `started`.
    deadline: Arc<AtomicU64>,
    started: Instant,
}

fn allow(context: &AuthContext, trusted: bool) -> bool {
    if trusted {
        return true;
    }
    match context.action {
        AuthAction::Attach { .. }
        | AuthAction::Detach { .. }
        | AuthAction::Transaction { .. }
        | AuthAction::Savepoint { .. }
        | AuthAction::Unknown { .. } => false,
        // Some pragmas change where files go or how safe they are. These only
        // look, and full-text search needs the last.
        AuthAction::Pragma { pragma_name, .. } => {
            ["table_info", "table_xinfo", "table_list", "index_list", "index_info", "data_version"]
                .contains(&pragma_name.to_lowercase().as_str())
        }
        AuthAction::Function { function_name } => {
            !["load_extension", "fts3_tokenizer"].contains(&function_name.to_lowercase().as_str())
        }
        AuthAction::Insert { table_name }
        | AuthAction::Delete { table_name }
        | AuthAction::DropTable { table_name }
        | AuthAction::AlterTable { table_name, .. }
        | AuthAction::Update { table_name, .. } => !table_name.eq_ignore_ascii_case(STEPS),
        _ => true,
    }
}

fn explain(error: rusqlite::Error) -> String {
    use rusqlite::ErrorCode::*;
    match error.sqlite_error_code() {
        Some(OperationInterrupted) => "database: took too long; add an index or do less at once".into(),
        Some(AuthorizationForStatementDenied) => {
            "database: not allowed here: attach, pragmas and transactions are genie's to use. \
             Each handler is already one transaction"
                .into()
        }
        Some(DiskFull) => "database: full; delete something first (the limit is 256 MB)".into(),
        _ => format!("database: {error}"),
    }
}

fn to_sql(value: &Value) -> Result<Sql, String> {
    Ok(match value {
        Value::Nil => Sql::Null,
        Value::Boolean(b) => Sql::Integer(*b as i64),
        Value::Integer(n) => Sql::Integer(*n),
        // Luau has only one kind of number; keep whole ones whole.
        Value::Number(n) if n.fract() == 0. && n.abs() < 9e15 => Sql::Integer(*n as i64),
        Value::Number(n) => Sql::Real(*n),
        Value::String(s) => match s.to_str() {
            Ok(text) => Sql::Text(text.to_string()),
            Err(_) => Sql::Blob(s.as_bytes().to_vec()),
        },
        v => return Err(format!("database: cannot store a {}; store its fields, or json text", v.type_name())),
    })
}

impl Db {
    /// Open it and run the steps of `schema` that have not run yet. Nothing is
    /// kept until `finish(true)`, so an extension that then fails to load
    /// leaves its data as it was.
    pub fn open(place: &Place, schema: &[String]) -> Result<Self, String> {
        let conn = match place {
            Place::Memory => Connection::open_in_memory(),
            Place::File(path) => {
                if let Some(parent) = path.parent() {
                    std::fs::create_dir_all(parent).map_err(|e| format!("database: {e}"))?;
                }
                Connection::open(path)
            }
        }
        .map_err(explain)?;
        let mut db = Db {
            conn,
            writing: Cell::new(false),
            trusted: Arc::new(AtomicBool::new(true)),
            deadline: Arc::default(),
            started: Instant::now(),
        };
        db.prepare_connection().map_err(explain)?;
        db.give(SCHEMA_BUDGET);
        db.begin()?;
        db.migrate(schema)?;
        Ok(db)
    }

    fn prepare_connection(&mut self) -> rusqlite::Result<()> {
        let conn = &mut self.conn;
        conn.busy_timeout(Duration::from_millis(200))?;
        conn.execute_batch(&format!(
            "pragma journal_mode = wal; pragma synchronous = normal; pragma foreign_keys = on;
             pragma trusted_schema = off; pragma max_page_count = {MAX_PAGES};"
        ))?;
        conn.set_db_config(DbConfig::SQLITE_DBCONFIG_DEFENSIVE, true)?;
        conn.set_limit(Limit::SQLITE_LIMIT_ATTACHED, 0)?;
        let trusted = self.trusted.clone();
        conn.authorizer(Some(move |context: AuthContext| match allow(&context, trusted.load(Relaxed)) {
            true => Authorization::Allow,
            false => Authorization::Deny,
        }))?;
        let (deadline, started) = (self.deadline.clone(), self.started);
        conn.progress_handler(
            1_000,
            Some(move || started.elapsed().as_millis() as u64 > deadline.load(Relaxed)),
        )?;
        self.trusted.store(false, Relaxed);
        Ok(())
    }

    /// How long statements may take from now on.
    pub fn give(&self, time: Duration) {
        self.deadline.store((self.started.elapsed() + time).as_millis() as u64, Relaxed);
    }

    fn own<R>(&self, f: impl FnOnce(&Connection) -> rusqlite::Result<R>) -> Result<R, String> {
        self.trusted.store(true, Relaxed);
        let result = f(&self.conn).map_err(explain);
        self.trusted.store(false, Relaxed);
        result
    }

    fn begin(&self) -> Result<(), String> {
        if !self.writing.get() {
            self.own(|c| c.execute_batch("begin immediate"))?;
            self.writing.set(true);
        }
        Ok(())
    }

    /// End the handler's transaction, if it wrote anything.
    pub fn finish(&self, keep: bool) -> Result<(), String> {
        if !self.writing.replace(false) {
            return Ok(());
        }
        self.give(SCHEMA_BUDGET); // a commit cut short would lose the work
        let result = if keep { self.own(|c| c.execute_batch("commit")) } else { Ok(()) };
        // Some errors end the transaction by themselves.
        if !self.conn.is_autocommit() {
            let _ = self.own(|c| c.execute_batch("rollback"));
        }
        result
    }

    fn migrate(&self, schema: &[String]) -> Result<(), String> {
        let done: Vec<String> = self.own(|c| {
            c.execute_batch(&format!("create table if not exists {STEPS} (step integer primary key, sql text not null)"))?;
            c.prepare(&format!("select sql from {STEPS} order by step"))?.query_map([], |r| r.get(0))?.collect()
        })?;
        for (i, old) in done.iter().enumerate() {
            if schema.get(i).is_none_or(|new| new.trim() != old.trim()) {
                return Err(format!(
                    "schema: step {} has already run on this database, so it cannot be changed or removed. \
                     Put it back and add a new step at the end. It was:\n{old}",
                    i + 1
                ));
            }
        }
        for (i, step) in schema.iter().enumerate().skip(done.len()) {
            self.conn.execute_batch(step).map_err(|e| format!("schema: step {}: {}", i + 1, explain(e)))?;
            self.own(|c| c.execute(&format!("insert into {STEPS} values (?, ?)"), (i as i64, step)))?;
        }
        Ok(())
    }

    /// Fill in `?`s from the arguments, or `:name`s from a single table.
    fn bind(statement: &mut rusqlite::Statement, args: &MultiValue) -> Result<(), String> {
        if let (1, Some(Value::Table(named))) = (args.len(), args.front()) {
            for i in 1..=statement.parameter_count() {
                let name = statement.parameter_name(i).ok_or(
                    "database: give values one by one for `?`, or one table of names for `:name`",
                )?;
                let value: Value = named.get(&name[1..]).map_err(|e| e.to_string())?;
                let value = to_sql(&value)?;
                statement.raw_bind_parameter(i, value).map_err(explain)?;
            }
            return Ok(());
        }
        // Trailing nils are easily lost on the way here, so allow for them.
        if args.len() > statement.parameter_count() {
            return Err(format!(
                "database: {} values for {} parameters",
                args.len(),
                statement.parameter_count()
            ));
        }
        for i in 1..=statement.parameter_count() {
            let value = args.get(i - 1).map_or(Ok(Sql::Null), to_sql)?;
            statement.raw_bind_parameter(i, value).map_err(explain)?;
        }
        Ok(())
    }

    /// Run one statement; the number of rows it changed, and the last new id.
    pub fn exec(&self, sql: &str, args: &MultiValue) -> Result<(usize, i64), String> {
        self.begin()?;
        let mut statement = self.conn.prepare(sql).map_err(explain)?;
        if statement.readonly() && statement.column_count() > 0 {
            return Err("genie.db.exec changes things; use genie.db.query to read".into());
        }
        Self::bind(&mut statement, args)?;
        let before = self.conn.total_changes();
        let mut rows = statement.raw_query();
        while rows.next().map_err(explain)?.is_some() {}
        drop(rows);
        Ok(((self.conn.total_changes() - before) as usize, self.conn.last_insert_rowid()))
    }

    /// Rows as tables keyed by column; a null is simply absent.
    pub fn query(&self, lua: &Lua, sql: &str, args: &MultiValue) -> mlua::Result<Table> {
        let fail = mlua::Error::runtime::<String>;
        let mut statement = self.conn.prepare(sql).map_err(|e| fail(explain(e)))?;
        if !statement.readonly() {
            return Err(fail("genie.db.query only reads; use genie.db.exec to change things".into()));
        }
        Self::bind(&mut statement, args).map_err(fail)?;
        let names: Vec<String> = statement.column_names().into_iter().map(String::from).collect();
        let found = lua.create_table()?;
        let mut rows = statement.raw_query();
        while let Some(row) = rows.next().map_err(|e| fail(explain(e)))? {
            if found.raw_len() == MAX_ROWS {
                return Err(fail(format!("genie.db.query: over {MAX_ROWS} rows; add a limit")));
            }
            let t = lua.create_table()?;
            for (i, name) in names.iter().enumerate() {
                match row.get_ref(i).map_err(|e| fail(explain(e)))? {
                    ValueRef::Null => {}
                    ValueRef::Integer(n) => t.raw_set(name.as_str(), n)?,
                    ValueRef::Real(n) => t.raw_set(name.as_str(), n)?,
                    ValueRef::Text(b) | ValueRef::Blob(b) => t.raw_set(name.as_str(), lua.create_string(b)?)?,
                }
            }
            found.raw_push(t)?;
        }
        Ok(found)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn steps(sql: &[&str]) -> Vec<String> {
        sql.iter().map(|s| s.to_string()).collect()
    }

    fn count(db: &Db) -> i64 {
        db.own(|c| c.query_row("select count(*) from t", [], |r| r.get(0))).unwrap()
    }

    fn temp(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("genie-test-db-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn it_is_confined_to_its_own_file() {
        let dir = temp("confined");
        let other = dir.join("other.db");
        Connection::open(&other).unwrap().execute_batch("create table secret (x)").unwrap();
        let db = Db::open(&Place::File(dir.join("mine.db")), &steps(&["create table t (x)"])).unwrap();
        db.finish(true).unwrap();
        let before = std::fs::read_dir(&dir).unwrap().count();
        let none = MultiValue::new();
        let out = dir.join("out.db");
        for sql in [
            format!("attach '{}' as o", other.display()),
            format!("vacuum into '{}'", out.display()),
            "vacuum".into(),
            "pragma journal_mode = delete".into(),
            format!("pragma temp_store_directory = '{}'", dir.display()),
            "pragma writable_schema = on".into(),
            "select load_extension('x')".into(),
            "select writefile('x', 'y')".into(),
            "select readfile('/etc/passwd')".into(),
            "select * from pragma_database_list".into(),
            "begin".into(),
            "commit".into(),
            "rollback".into(),
            "savepoint s".into(),
            format!("delete from {STEPS}"),
            format!("drop table {STEPS}"),
            "insert into t values (1); insert into t values (2)".into(),
        ] {
            let result = db.exec(&sql, &none);
            assert!(result.is_err(), "{sql}: {result:?}");
            let lua = Lua::new();
            assert!(db.query(&lua, &sql, &none).is_err(), "{sql}");
        }
        for step in [format!("attach '{}' as o", other.display()), format!("vacuum into '{}'", out.display()), "commit".into()] {
            assert!(Db::open(&Place::Memory, &[step.clone()]).is_err(), "{step}");
        }
        db.finish(false).unwrap();
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), before, "no new files");
        assert_eq!(count(&db), 0);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn the_schema_grows_by_steps() {
        let dir = temp("schema");
        let place = Place::File(dir.join("a.db"));
        let one = "create table t (x)";
        let db = Db::open(&place, &steps(&[one])).unwrap();
        db.exec("insert into t values (1)", &MultiValue::new()).unwrap();
        db.finish(true).unwrap();
        drop(db);
        // One that is not finished, as when the extension fails to load.
        drop(Db::open(&place, &steps(&[one, "alter table t add y"])).unwrap());
        let db = Db::open(&place, &steps(&[one, "alter table t add z default 5; create index i on t (z)"])).unwrap();
        db.finish(true).unwrap();
        let z: i64 = db.own(|c| c.query_row("select z from t", [], |r| r.get(0))).unwrap();
        assert_eq!(z, 5);
        drop(db);
        let error = Db::open(&place, &steps(&["create table t (x, y)"])).err().unwrap();
        assert!(error.contains("step 1 has already run") && error.contains(one), "{error}");
        let error = Db::open(&Place::Memory, &steps(&[one, "nonsense"])).err().unwrap();
        assert!(error.contains("step 2"), "{error}");
        // Full-text search is worth having, and keeps its own tables.
        Db::open(&Place::Memory, &steps(&["create virtual table t using fts5(body)", "insert into t values ('hello there')"]))
            .unwrap();
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn slow_statements_are_stopped() {
        let db = Db::open(&Place::Memory, &[]).unwrap();
        db.give(Duration::from_millis(50));
        let slow = "with recursive n(i) as (select 1 union all select i + 1 from n) select count(*) as c from n";
        let error = db.query(&Lua::new(), slow, &MultiValue::new()).unwrap_err().to_string();
        assert!(error.contains("took too long"), "{error}");
    }
}
