import { monogram } from "../lib/format";

// Company logos, bundled with the app and never fetched. The file
// name is the provider id; one-colour logos use currentColor.
const files = import.meta.glob<string>("../assets/logos/*.svg", { query: "?raw", import: "default", eager: true });
const logos: Record<string, string> = Object.fromEntries(
  Object.entries(files).map(([path, svg]) => [path.slice(path.lastIndexOf("/") + 1, -4), svg]),
);

/** A provider without a logo (custom ones) gets a stable monogram tile. */
function hueFor(name: string): number {
  let h = 0;
  for (const c of name) h = (h * 31 + c.charCodeAt(0)) % 360;
  return h;
}

export function ProviderMark({ id, name, size = 32 }: { id: string; name: string; size?: number }) {
  const logo = logos[id];
  if (logo) {
    return (
      <span
        className="mark logo"
        aria-hidden="true"
        style={{ width: size, height: size, fontSize: size * 0.6 }}
        // Our own bundled files, not user or remote content.
        dangerouslySetInnerHTML={{ __html: logo }}
      />
    );
  }
  const hue = hueFor(name);
  return (
    <span
      className="mark"
      aria-hidden="true"
      style={{
        width: size,
        height: size,
        fontSize: size * 0.38,
        background: `hsl(${hue} 45% 22%)`,
        color: `hsl(${hue} 70% 78%)`,
        borderColor: `hsl(${hue} 40% 32%)`,
      }}
    >
      {monogram(name)}
    </span>
  );
}
