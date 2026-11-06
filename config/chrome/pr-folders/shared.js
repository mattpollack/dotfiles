export const ALARM = 'pr-folders-sync';

export const DEFAULTS = {
  token: '',
  intervalMinutes: 2,
  collapsed: true,
  discardAfterLoad: true,
  folders: [
    {
      id: 'review',
      title: 'Review requests',
      color: 'yellow',
      query: 'is:open is:pr review-requested:@me archived:false',
    },
    {
      id: 'reviewed',
      title: 'Reviewed, not approved',
      color: 'orange',
      query: 'is:open is:pr reviewed-by:@me -author:@me archived:false',
      filter: 'not-approved-by-me',
    },
    {
      id: 'mine',
      title: 'My PRs',
      color: 'blue',
      query: 'is:open is:pr author:@me archived:false',
    },
  ],
};

// Client-side filters applied after the search, for things the search syntax
// can't express. Each receives the PR and the viewer's login.
export const FILTERS = {
  none: { label: 'No filter', test: () => true },
  'not-approved-by-me': {
    label: "I haven't approved",
    test: (pr, me) => !pr.opinions.some((r) => r.author === me && r.state === 'APPROVED'),
  },
  'changes-requested-by-me': {
    label: 'I requested changes',
    test: (pr, me) => pr.opinions.some((r) => r.author === me && r.state === 'CHANGES_REQUESTED'),
  },
};

export const COLORS = ['grey', 'blue', 'red', 'yellow', 'green', 'pink', 'purple', 'cyan', 'orange'];

export async function getSettings() {
  const { settings } = await chrome.storage.local.get('settings');
  return { ...DEFAULTS, ...(settings || {}) };
}

export async function saveSettings(settings) {
  await chrome.storage.local.set({ settings });
}

// "owner/repo#123" from any github.com PR URL, including /files, /commits, etc.
export function prKey(url) {
  if (!url) return null;
  const m = url.match(/^https:\/\/github\.com\/([^/]+)\/([^/]+)\/pull\/(\d+)(?:[/?#]|$)/);
  return m ? `${m[1]}/${m[2]}#${m[3]}` : null;
}
