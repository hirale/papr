// Minimal stroke icon set — ported 1:1 from the design prototype (icons.jsx).

const STROKE = 1.6;

export type IconName =
  | "circle" | "rss" | "check" | "check-all" | "sparkle" | "open"
  | "refresh" | "settings" | "chevron-right" | "globe" | "arrow-up" | "eye"
  | "x" | "copy" | "list" | "alert" | "papr";

interface Props {
  name: IconName;
  size?: number;
  color?: string;
  className?: string;
}

export default function Icon({
  name,
  size = 16,
  color = "currentColor",
  className,
}: Props) {
  // Icons are decorative — every place that renders one also supplies a
  // text label or an aria-label, so hide the SVG from assistive tech.
  const p = {
    width: size,
    height: size,
    viewBox: "0 0 24 24",
    fill: "none",
    stroke: color,
    strokeWidth: STROKE,
    strokeLinecap: "round" as const,
    strokeLinejoin: "round" as const,
    className,
    "aria-hidden": true,
  };

  switch (name) {
    case "circle":
      return <svg {...p}><circle cx="12" cy="12" r="8" /></svg>;
    case "rss":
      return <svg {...p}><path d="M4 11a9 9 0 0 1 9 9M4 4a16 16 0 0 1 16 16" /><circle cx="5" cy="19" r="1.5" fill={color} stroke="none" /></svg>;
    case "check":
      return <svg {...p}><path d="M4 12l5 5L20 6" /></svg>;
    case "check-all":
      return <svg {...p}><path d="M3 12l4 4 8-8M11 16l5 5L24 11" /></svg>;
    case "sparkle":
      return <svg {...p}><path d="M12 4l1.7 4.3L18 10l-4.3 1.7L12 16l-1.7-4.3L6 10l4.3-1.7zM19 4.5l.7 1.8L21.5 7l-1.8.7L19 9.5l-.7-1.8L16.5 7l1.8-.7zM6 16l.7 1.8L8.5 18.5l-1.8.7L6 21l-.7-1.8L3.5 18.5l1.8-.7z" /></svg>;
    case "open":
      return <svg {...p}><path d="M14 4h6v6M20 4l-8 8M19 13v5a2 2 0 0 1-2 2H6a2 2 0 0 1-2-2V7a2 2 0 0 1 2-2h5" /></svg>;
    case "refresh":
      return <svg {...p}><path d="M20 8a8 8 0 0 0-14 0M20 4v4h-4M4 16a8 8 0 0 0 14 0M4 20v-4h4" /></svg>;
    case "settings":
      return <svg {...p}><circle cx="12" cy="12" r="3" /><path d="M19.4 15a1.65 1.65 0 0 0 .33 1.82l.06.06a2 2 0 1 1-2.83 2.83l-.06-.06a1.65 1.65 0 0 0-1.82-.33 1.65 1.65 0 0 0-1 1.51V21a2 2 0 0 1-4 0v-.09A1.65 1.65 0 0 0 9 19.4a1.65 1.65 0 0 0-1.82.33l-.06.06a2 2 0 1 1-2.83-2.83l.06-.06a1.65 1.65 0 0 0 .33-1.82 1.65 1.65 0 0 0-1.51-1H3a2 2 0 0 1 0-4h.09A1.65 1.65 0 0 0 4.6 9a1.65 1.65 0 0 0-.33-1.82l-.06-.06a2 2 0 1 1 2.83-2.83l.06.06a1.65 1.65 0 0 0 1.82.33H9a1.65 1.65 0 0 0 1-1.51V3a2 2 0 0 1 4 0v.09a1.65 1.65 0 0 0 1 1.51 1.65 1.65 0 0 0 1.82-.33l.06-.06a2 2 0 1 1 2.83 2.83l-.06.06a1.65 1.65 0 0 0-.33 1.82V9a1.65 1.65 0 0 0 1.51 1H21a2 2 0 0 1 0 4h-.09a1.65 1.65 0 0 0-1.51 1z" /></svg>;
    case "chevron-right":
      return <svg {...p}><path d="M9 6l6 6-6 6" /></svg>;
    case "globe":
      return <svg {...p}><circle cx="12" cy="12" r="9" /><path d="M3 12h18M12 3a14 14 0 0 1 0 18M12 3a14 14 0 0 0 0 18" /></svg>;
    case "arrow-up":
      return <svg {...p}><path d="M12 19V5M5 12l7-7 7 7" /></svg>;
    case "eye":
      return <svg {...p}><path d="M2 12s3.5-7 10-7 10 7 10 7-3.5 7-10 7S2 12 2 12z" /><circle cx="12" cy="12" r="3" /></svg>;
    case "x":
      return <svg {...p}><path d="M6 6l12 12M18 6L6 18" /></svg>;
    case "copy":
      return <svg {...p}><rect x="9" y="9" width="11" height="11" rx="2" /><path d="M5 15V5a2 2 0 0 1 2-2h10" /></svg>;
    case "list":
      return <svg {...p}><path d="M4 6h16M4 12h16M4 18h16" /></svg>;
    case "alert":
      return <svg {...p}><path d="M12 4L2.5 20.5h19zM12 10v5" /><circle cx="12" cy="17.6" r="0.4" fill={color} stroke="none" /></svg>;
    case "papr":
      return <svg {...p}><path d="M5 3h8.5L19 8.5V21H5Z" /><path d="M13.5 3v5.5H19" /><path d="M8 13.5a3.5 3.5 0 0 1 3.5 3.5M8 11a6 6 0 0 1 6 6" /><circle cx="8" cy="17" r="1.15" fill={color} stroke="none" /></svg>;
    default:
      return null;
  }
}
