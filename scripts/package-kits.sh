#!/usr/bin/env bash
# Makes the packages of the kits for bots (sdk/) as PyPI, npm and crates.io take
# them, in <folder>/{python,npm,crates}. The new bot of Python and TypeScript runs
# its tests with the package in place of its kit; that of Rust is built alone.
# Publishes nothing: see CONTRIBUTING.md. Go has no package: it takes the sources
# at a tag.
#
# Needs what scripts/kits.sh needs.
#
#   scripts/package-kits.sh <folder>
set -euo pipefail
cd "$(dirname "$0")/.."
mkdir -p "$1"
out=$(cd "$1" && pwd)
rm -rf "$out"/{python,npm,crates}
mkdir -p "$out"/{python,npm,crates}
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

echo "== python"
cp -R sdk/python "$work/python"
cp LICENSE "$work/python/"
python3 -m build --outdir "$out/python" "$work/python"
python3 -m venv "$work/venv"
"$work"/venv/bin/pip install -q --no-index "$out"/python/*.whl
(cd sdk/python/template && "$work/venv/bin/python" -B -m unittest)

echo "== typescript"
(cd sdk/typescript && pnpm install --frozen-lockfile && rm -rf dist && pnpm build)
mkdir "$work/npm"
cp -R sdk/typescript/{package.json,README.md,dist} LICENSE "$work/npm/"
(cd "$work/npm" && npm pack --pack-destination "$out/npm")
cp -R sdk/typescript/template "$work/bot"
cd "$work/bot"
name=$(node -p 'require(process.argv[1]).name' "$work/npm/package.json")
# the names that the bot imports now lead to the package
node - "$name" <<'JS'
const fs = require("node:fs");
const bot = JSON.parse(fs.readFileSync("package.json", "utf8"));
bot.imports = { "#hearth-bot": process.argv[2], "#hearth-bot/testing": `${process.argv[2]}/testing` };
fs.writeFileSync("package.json", JSON.stringify(bot));
JS
npm install --silent --no-audit --no-fund "$out"/npm/*.tgz
node --test
cd - > /dev/null
# its types, as the editor of who writes a bot reads them
cat > "$work/bot/tsconfig.json" <<JSON
{
  "extends": "$PWD/sdk/typescript/tsconfig.json",
  "compilerOptions": { "typeRoots": ["$PWD/sdk/typescript/node_modules/@types"] },
  "include": ["*.ts"]
}
JSON
sdk/typescript/node_modules/.bin/tsc -p "$work/bot"

echo "== rust"
# builds it from its package
rm -f target/package/hearth-bot-sdk-*.crate
cargo package --locked -p hearth-bot-sdk
cp target/package/hearth-bot-sdk-*.crate "$out/crates/"

ls -l "$out"/*
