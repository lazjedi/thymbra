# Thymbra documentation site

The user documentation, built with [Astro Starlight](https://starlight.astro.build). It is outside the Cargo workspace, like `ui/`.

- `src/content/docs/`: the pages, in Markdown (`index.mdx` is the home page). The sidebar's order is in `astro.config.mjs`.
- `src/styles/`: the app's colors and fonts (`ui/src/css/tokens.css`), mapped onto Starlight's variables.
- `src/fonts/`: Roboto Flex and Roboto Mono, copied from `ui/src/fonts/` with their licenses.
- `src/assets/logo.svg`, `public/favicon.svg`: the app icon (`ui/src-tauri/icons/icon.svg`) without its margin.

The specifications in `docs/spec/` and the decisions in `docs/adr/` stay in the repository; the reference pages here say the same for users, without the reasons. When a spec changes something a user sees, change its page here too.

## Build and view it

```sh
cd site
npm ci
npm run dev       # http://localhost:4321/thymbra/, reloads on every change
npm run build     # into dist/; fails on a broken link between pages
npm run preview   # serves dist/
```

Links between pages start with the base, `/thymbra/`: `[CLI](/thymbra/reference/cli/)`. `npm run build` checks every one of them, headings after `#` too (`starlight-links-validator`); CI runs it (`.github/workflows/ci.yml`, job `site`).

The site is published on GitHub Pages at <https://lazjedi.github.io/thymbra/>: `.github/workflows/pages.yml` builds and deploys it after every change to `site/` on `main`, and CI's `site` job builds it for pull requests. `site` and `base` in `astro.config.mjs` are those of that project site.
