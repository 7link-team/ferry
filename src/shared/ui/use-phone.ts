import { useSyncExternalStore } from "react";

/** Whether a media query matches; false where media queries are unavailable. */
function useMedia(media: string): boolean {
  return useSyncExternalStore(
    notify => {
      if (typeof window.matchMedia !== "function") return () => {};
      const query = window.matchMedia(media);
      query.addEventListener("change", notify);
      return () => query.removeEventListener("change", notify);
    },
    () => typeof window.matchMedia === "function" && window.matchMedia(media).matches,
  );
}

/** Phone layout (< 768px, the `md` breakpoint). */
export const usePhone = () => useMedia("(max-width: 767px)");
/** A finger rather than a mouse; matches the `pointer-coarse:` styles. */
export const useCoarsePointer = () => useMedia("(pointer: coarse)");
