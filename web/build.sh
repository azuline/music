#!/usr/bin/env bash
# Build the browser bundle of the web app into web/dist, which the `music` binary embeds.
# The packages are installed from the tarballs of web/vendor, so the build needs no network.
set -euo pipefail
cd "$(dirname "$0")"

pnpm install --offline --frozen-lockfile --silent
rm -rf dist
mkdir -p dist/fonts
esbuild src/main.tsx --bundle --minify --format=esm --target=es2022 --define:process.env.NODE_ENV='"production"' --outfile=dist/app.js --log-level=warning
tailwindcss --input src/app.css --output dist/app.css --minify 2>/dev/null
cp index.html dist/
cp src/fonts/*.woff2 dist/fonts/
