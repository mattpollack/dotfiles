# PR Folders

Arc-style "live folders" for GitHub pull requests, built on Chrome tab groups.
With vertical tabs enabled, each folder is a collapsible group in the sidebar
that stays in sync with a GitHub search query.

## Install

1. `chrome://extensions` → enable **Developer mode** → **Load unpacked** →
   pick `~/.config/chrome/pr-folders` (this directory).
2. Click the extension's **Settings** and paste a GitHub token:
   - Fine-grained PAT: *Pull requests: Read-only* on the repos you care about, or
   - Classic PAT with `repo` scope (needed for private repos).
3. Save. Three groups appear: **Review requests**, **Reviewed, not approved**
   (PRs you commented on or requested changes to, until you approve), and
   **My PRs**.

Pin the action to the toolbar to see a badge with the total PR count.

## Behaviour

- Searches run through the GraphQL API, which also returns each reviewer's
  latest approve/request-changes review. Folders can apply a client-side
  filter on that: "I haven't approved" or "I requested changes".
- Polls GitHub every 2 minutes (configurable, min 30s). Each folder is one
  search query; edit or add queries in Settings.
- New PRs open as background tabs inside the group. By default they are
  discarded once loaded, so the title shows but no memory is used until clicked.
- PRs that drop out of the query (merged, closed, review done) have their tabs
  closed, unless that tab is the one you're currently looking at.
- Closing a PR tab yourself dismisses it until the PR is updated again.
- After every sync the folders are moved to the top of the tab strip, right
  below any pinned tabs, in the order they appear in Settings. If they end up in
  different windows they are pulled back into the first folder's window.
- Groups are found by title after a browser restart, so renaming a group in
  Chrome will make the extension create a fresh one.
- The same PR is only ever placed in the first folder whose query matches it.

## Dev loop

Edit files, then hit the reload icon on `chrome://extensions`. The service
worker log is under **Inspect views: service worker** on the same page.
