import { fileURLToPath } from "node:url";
import { defineConfig, type Plugin } from "vite";
import { svelte } from "@sveltejs/vite-plugin-svelte";

// The website (site/): its own build, apart from the app's. The app's build
// (vite.config.ts) starts from index.html and fills dist/, which is what Tauri
// ships; nothing here adds to either. Vercel runs `npm run build:site` and
// serves site/dist (see vercel.json).

const repo = fileURLToPath(new URL(".", import.meta.url));
const site = fileURLToPath(new URL("./site", import.meta.url));

const DEFAULT_GA_ID = "G-JLZVX8P9KE";

function resolveSiteOrigin(): string {
  const raw =
    process.env.SITE_URL ||
    (process.env.VERCEL_PROJECT_PRODUCTION_URL ? `https://${process.env.VERCEL_PROJECT_PRODUCTION_URL}` : "") ||
    (process.env.VERCEL_URL ? `https://${process.env.VERCEL_URL}` : "");
  return raw.replace(/\/+$/, "");
}

function resolveGaId(): string {
  if (process.env.GA_MEASUREMENT_ID !== undefined) return process.env.GA_MEASUREMENT_ID.trim();
  return process.env.VERCEL_ENV === "production" ? DEFAULT_GA_ID : "";
}

function siteMetaPlugin(): Plugin {
  const origin = resolveSiteOrigin();
  const gaId = resolveGaId();
  return {
    name: "tilde-site-meta",
    transformIndexHtml(html, ctx) {
      const canonical = origin ? `<link rel="canonical" href="${origin}/" />\n    <meta property="og:url" content="${origin}/" />` : "";
      const analytics =
        !ctx.server && gaId
          ? [
              `<script async src="https://www.googletagmanager.com/gtag/js?id=${encodeURIComponent(gaId)}"></script>`,
              `    <script>`,
              `      window.dataLayer = window.dataLayer || [];`,
              `      function gtag(){dataLayer.push(arguments);}`,
              `      gtag('js', new Date());`,
              `      gtag('config', ${JSON.stringify(gaId)});`,
              `    </script>`,
            ].join("\n")
          : "";
      return html
        .replaceAll("%SITE_ORIGIN%", origin)
        .replace("<!-- %CANONICAL_TAGS% -->", canonical)
        .replace("<!-- %ANALYTICS_TAGS% -->", analytics);
    },
    generateBundle() {
      this.emitFile({
        type: "asset",
        fileName: "robots.txt",
        source: `User-agent: *\nAllow: /\n` + (origin ? `\nSitemap: ${origin}/sitemap.xml\n` : ""),
      });
      if (!origin) return;
      this.emitFile({
        type: "asset",
        fileName: "sitemap.xml",
        source:
          `<?xml version="1.0" encoding="UTF-8"?>\n` +
          `<urlset xmlns="http://www.sitemaps.org/schemas/sitemap/0.9">\n` +
          `  <url>\n    <loc>${origin}/</loc>\n    <changefreq>weekly</changefreq>\n    <priority>1.0</priority>\n  </url>\n` +
          `</urlset>\n`,
      });
    },
  };
}

export default defineConfig({
  root: site,
  plugins: [svelte({ configFile: `${repo}/svelte.config.js` }), siteMetaPlugin()],
  clearScreen: false,
  build: {
    outDir: "dist",
    emptyOutDir: true,
  },
  server: {
    // Not 1420: that is the app's own dev server.
    port: 1430,
    strictPort: true,
    host: "127.0.0.1",
    // The site draws on the app's own source (src/), one folder up.
    fs: { allow: [repo] },
  },
});
