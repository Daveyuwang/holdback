/** The name, on 783 by 150 units, from stems and rings. What is still open stands in the door of the `h`. */
const stem = (x: number, top = 0) => `M${x + 3} ${top}h21q3 0 3 3v${144 - top}q0 3-3 3h-21q-3 0-3-3v-${144 - top}q0-3 3-3z`;
const ring = (x: number) => `M${x + 50} 50a50 50 0 1 1 0 100a50 50 0 1 1 0-100zm0 27a23 23 0 1 0 0 46a23 23 0 1 0 0-46z`;
const h = (width: number) => `${stem(0)}M27 50H${width - 50}a50 50 0 0 1 50 50v47q0 3-3 3h-21q-3 0-3-3v-47a23 23 0 0 0-23-23H27z`;
const c = "M681.3 67.9a50 50 0 1 0 0 64.2l-20.7-17.3a23 23 0 1 1 0-29.6z";
const k = `${stem(689.3)}M715.3 91l30-41h35l-37 47 40 53h-35l-25-37-8 6z`;
const NAME = [h(100), ring(111), stem(222), ring(260), stem(333), stem(371), ring(371), ring(482), stem(555, 50), c, k].join("");

export const Logo = ({ open }: { open: boolean }) => (
  <svg className="logo" viewBox="0 0 784 150" role="img" aria-label="holdback">
    <path d={NAME} fill="currentColor" />
    <path className={open ? "door" : "door out"} d="M33 100a17 17 0 0 1 34 0v48q0 2-2 2H35q-2 0-2-2z" fill="var(--pen)" />
  </svg>
);

/** The `h` alone, where there is no room for the name. While something takes long, what is in its door breathes. */
export const Sign = ({ open }: { open: boolean }) => (
  <svg className="sign" viewBox="0 0 116 150" aria-hidden="true">
    <path d={h(116)} fill="currentColor" />
    <path className={open ? "door" : "door out"} d="M34 100a16 16 0 0 1 16-16h16a16 16 0 0 1 16 16v48q0 2-2 2H36q-2 0-2-2z" fill="var(--pen)" />
  </svg>
);

/** The `h` for the tab of the browser. When something calls the user, it stands on yellow. */
export const icon = (open: boolean, calls: boolean) => {
  const night = calls ? "" : "@media(prefers-color-scheme:dark){path{fill:#f3f5f7}}";
  const door = open && !calls ? '<path class="o" d="M27 77h39a23 23 0 0 1 23 23v50H27z"/>' : "";
  const drawn = `<style>path{fill:#101216}${night}.o{fill:#ffdf3a}</style>${calls ? '<rect class="o" x="-62" y="-45" width="240" height="240" rx="56"/>' : ""}<path d="${h(116)}"/>${door}`;
  return `data:image/svg+xml,${encodeURIComponent(`<svg xmlns="http://www.w3.org/2000/svg" viewBox="${calls ? "-62 -45 240 240" : "-17 0 150 150"}">${drawn}</svg>`)}`;
};
