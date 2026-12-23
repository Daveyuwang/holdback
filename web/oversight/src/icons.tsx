/** The icons, all drawn on 24 units with one stroke. */
const PATHS = {
  check: <path d="m5 12.5 4.5 4.5L19 7.5" />,
  cross: <path d="m6.5 6.5 11 11m0-11-11 11" />,
  ask: <path d="M8.5 9a3.5 3.5 0 1 1 5 3.2c-1 .5-1.5 1.2-1.5 2.3M12 18.5v.1" />,
  spin: <path d="M12 4a8 8 0 1 1-8 8" />,
  copy: <><rect x="9" y="9" width="11" height="11" rx="2.5" /><path d="M5 15H4V4h11v1" /></>,
  undo: <path d="M4 9h10a5.5 5.5 0 0 1 0 11H9M4 9l4.5-4.5M4 9l4.5 4.5" />,
  next: <path d="m9 6 6 6-6 6" />,
  down: <path d="m6 9 6 6 6-6" />,
  search: <><circle cx="11" cy="11" r="6.5" /><path d="m16 16 4.5 4.5" /></>,
  lock: <><rect x="5" y="11" width="14" height="9" rx="2" /><path d="M8 11V8a4 4 0 0 1 8 0v3" /></>,
  unlock: <><rect x="5" y="11" width="14" height="9" rx="2" /><path d="M8 11V8a4 4 0 0 1 7.7-1.5" /></>,
  theme: <><circle cx="12" cy="12" r="8.5" /><path d="M12 3.5a8.5 8.5 0 0 1 0 17z" fill="currentColor" /></>,
  screen: <><rect x="3.5" y="5" width="17" height="11" rx="2" /><path d="M9 20h6M12 16v4" /></>,
  sun: <><circle cx="12" cy="12" r="4" /><path d="M12 3v2M12 19v2M3 12h2M19 12h2M5.6 5.6 7 7M17 17l1.4 1.4M5.6 18.4 7 17M17 7l1.4-1.4" /></>,
  moon: <path d="M20 14.5A8.5 8.5 0 0 1 9.5 4a8.5 8.5 0 1 0 10.5 10.5z" />,
  laptop: <><rect x="5" y="5" width="14" height="10" rx="1.5" /><path d="M2.5 19h19" /></>,
  up: <path d="M12 19V5m-6 6 6-6 6 6" />,
  stop: <rect x="7" y="7" width="10" height="10" rx="2" fill="currentColor" />,
  eye: <><path d="M2.5 12S6 5.5 12 5.5 21.5 12 21.5 12 18 18.5 12 18.5 2.5 12 2.5 12z" /><circle cx="12" cy="12" r="2.8" /></>,
  plus: <path d="M12 5v14M5 12h14" />,
  cloud: <path d="M7 18.5a4 4 0 0 1-.5-8A6 6 0 0 1 18 11a3.8 3.8 0 0 1-.5 7.5z" />,
  far: <path d="M4 5h16M4 12h9M4 19h16" />,
  near: <><path d="M4 12h16" /><circle cx="9" cy="12" r="2.6" fill="var(--bg)" /><path d="M16 8v8" /></>,
} as const;

export type Name = keyof typeof PATHS;

export const Icon = ({ name }: { name: Name }) => (
  <svg className={name === "spin" ? "i spin" : "i"} viewBox="0 0 24 24" aria-hidden="true">
    {PATHS[name]}
  </svg>
);

export const Logo = () => (
  <svg className="logo" viewBox="0 0 20 17" aria-hidden="true">
    <rect width="20" height="7.5" rx="2" fill="var(--pen)" />
    <rect y="9.5" width="13" height="7.5" rx="2" fill="var(--bar)" />
  </svg>
);
