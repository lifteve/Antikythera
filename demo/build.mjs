// Run after the locked WASM build. Only the generated directory is served.
import {createHash} from "node:crypto";
import {execFileSync} from "node:child_process";
import {readFileSync, mkdirSync, writeFileSync} from "node:fs";

const revision = execFileSync("git", ["rev-parse", "HEAD"], {encoding:"utf8"}).trim();
if (!/^[a-f0-9]{40}$/.test(revision)) throw Error("Missing source revision");
const read = path => readFileSync("site/" + path, "utf8").replaceAll("\r\n", "\n");
const hash = text => createHash("sha256").update(text).digest("base64");
const helper = readFileSync("demo/terminal.py");
const script = read("room.js")
  .replace('"{{TERMINAL_WORKER}}"', () => JSON.stringify(read("terminal-worker.js")))
  .replace('"{{HELPER_HASH}}"', JSON.stringify(createHash("sha256").update(helper).digest("hex")))
  .replace('"{{REVISION}}"', JSON.stringify(revision));
const style = read("style.css") + "\n" + read("demo.css");
const common = {
  SOURCE: "https://github.com/lifteve/Antikythera/blob/" + revision,
  ICON: "data:image/svg+xml;base64," + readFileSync("site/assets/antikythera-icon.svg", "base64"),
};
const out = "demo/target/pages";
mkdirSync(out + "/playground", {recursive:true});

function build(template, path, css, js, extra = {}) {
  if (/<\/script/i.test(js) || /<\/style/i.test(css)) throw Error("Unsafe inline closing tag");
  const values = {...common, ...extra, STYLE:css, STYLE_HASH:hash(css), SCRIPT:js, SCRIPT_HASH:hash(js)};
  const html = read(template).replace(/\{\{([A-Z_]+)\}\}/g, (_, key) => {
    if (!Object.hasOwn(values, key)) throw Error("Unknown template field " + key);
    return values[key];
  });
  writeFileSync(out + path, html);
}

build("index.html", "/index.html", read("style.css"), read("legacy.js"));
build("playground.html", "/playground/index.html", style, script, {
  WASM: readFileSync("site/room.wasm", "base64")
});
writeFileSync(out + "/.nojekyll", "");
// Local preview only. Production downloads the immutable source revision.
writeFileSync(out + "/terminal.py",helper);
console.log("Built overview and playground in " + out + " for " + revision);
