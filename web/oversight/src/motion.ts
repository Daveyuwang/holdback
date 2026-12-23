import { useEffect, useLayoutEffect, useRef, useState } from "react";

/* Motion answers one question: what just changed? It is over within 0.3 s, moves nothing that stayed the same, and is
   left out where the system asks for less of it. Styles do most of it; here is what they cannot do. */
const LONGEST = 300;
export const still = () => matchMedia("(prefers-reduced-motion: reduce)").matches;

let played = false;
/** For what was only just drawn, as a class. The first picture of a visit comes in from left to right. Any later one is
 * there at once, and from then on only what is new in it moves. */
export function useNew() {
  const [is, set] = useState(played ? " new" : " new play");
  useEffect(() => {
    played = true;
    const timer = setTimeout(() => set(""), LONGEST);
    return () => clearTimeout(timer);
  }, []);
  return is;
}

/** Shows how something goes: a copy stays in its place for a moment, and nobody can press it. */
export function leave(e: HTMLElement | null | undefined, how = "gone") {
  if (!e?.isConnected || still()) return;
  const copy = e.cloneNode(true) as HTMLElement;
  copy.inert = true;
  copy.classList.add(how);
  for (const x of [copy, ...copy.querySelectorAll<HTMLElement>("[data-open]")]) delete x.dataset.open;
  e.after(copy);
  setTimeout(() => copy.remove(), LONGEST);
}

/** What carries this ref leaves that way once it is taken from the page. */
export function useLeave<T extends HTMLElement>() {
  const ref = useRef<T>(null);
  useLayoutEffect(() => () => leave(ref.current), []);
  return ref;
}

/** Plays `frames` on what carries the ref whenever `value` is not what it was. */
export function useChange<T extends HTMLElement>(value: unknown, frames: PropertyIndexedKeyframes, ref = useRef<T>(null)) {
  const was = useRef(value);
  useEffect(() => {
    if (was.current !== value && !still()) ref.current?.animate(frames, { duration: 240, easing: "cubic-bezier(.2, .8, .2, 1)" });
    was.current = value;
  }, [value]);
  return ref;
}
