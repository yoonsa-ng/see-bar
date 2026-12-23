import { useEffect, useState } from "react";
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

/** How a website's logo sits on the dark tile: one with its own background
 *  fills it, and a dark one on transparency gets a light tile. */
function fitOf(img: HTMLImageElement): "full" | "light" | "plain" {
  const n = 32;
  const canvas = document.createElement("canvas");
  canvas.width = canvas.height = n;
  const g = canvas.getContext("2d");
  if (!g) return "plain";
  g.drawImage(img, 0, 0, n, n);
  const px = g.getImageData(0, 0, n, n).data;
  let solid = 0;
  let light = 0;
  for (let i = 0; i < px.length; i += 4) {
    const a = px[i + 3] / 255;
    solid += a;
    light += a * (0.2126 * px[i] + 0.7152 * px[i + 1] + 0.0722 * px[i + 2]);
  }
  if (solid / (n * n) > 0.93) return "full";
  return solid > 0 && light / solid < 80 ? "light" : "plain";
}

function SiteLogo({ src, size, onBad }: { src: string; size: number; onBad: () => void }) {
  const [fit, setFit] = useState<"full" | "light" | "plain">("plain");
  return (
    <span className={`mark logo site ${fit}`} aria-hidden="true" style={{ width: size, height: size }}>
      <img src={src} alt="" draggable={false} onLoad={(e) => setFit(fitOf(e.currentTarget))} onError={onBad} />
    </span>
  );
}

export function ProviderMark({ id, name, size = 32, image }: { id: string; name: string; size?: number; image?: string | null }) {
  const [bad, setBad] = useState(false);
  useEffect(() => setBad(false), [image]);
  if (image && !bad) return <SiteLogo src={image} size={size} onBad={() => setBad(true)} />;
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
