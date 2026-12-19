// Thymbra's documentation site (Astro Starlight). The pages are in
// src/content/docs/. `npm run build` also checks every link between them
// (starlight-links-validator) and fails on a broken one.
import { defineConfig } from "astro/config";
import starlight from "@astrojs/starlight";
import starlightLinksValidator from "starlight-links-validator";

export default defineConfig({
  // Where the site will live once it is published: a GitHub Pages project
  // site. Links between pages start with the base, `/thymbra/`.
  site: "https://lazjedi.github.io",
  base: "/thymbra",
  trailingSlash: "always",
  integrations: [
    starlight({
      title: "Thymbra",
      description: "Local-first routines, written in Markdown.",
      logo: { src: "./src/assets/logo.svg" },
      favicon: "/favicon.svg",
      social: [
        { icon: "github", label: "GitHub", href: "https://github.com/lazjedi/thymbra" },
      ],
      customCss: ["./src/styles/fonts.css", "./src/styles/theme.css"],
      expressiveCode: {
        styleOverrides: { borderRadius: "12px" },
        // A procedure's ```step blocks and a run log's ```event blocks are YAML.
        shiki: { langAlias: { step: "yaml", event: "yaml" } },
      },
      plugins: [starlightLinksValidator()],
      sidebar: [
        { label: "Introduction", slug: "index" },
        {
          label: "Getting started",
          items: ["getting-started/install", "getting-started/first-procedure"],
        },
        {
          label: "Guides",
          items: [
            "guides/writing-procedures",
            "guides/schedules",
            "guides/approvals",
            "guides/secrets",
            "guides/agents",
            "guides/plugins",
            "guides/desktop-app",
          ],
        },
        {
          label: "Reference",
          items: [
            "reference/procedure-format",
            "reference/cli",
            "reference/workspace",
            "reference/run-logs",
          ],
        },
      ],
    }),
  ],
});
