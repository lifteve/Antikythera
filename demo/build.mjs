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
if (/<\/script/i.test(script) || /<\/style/i.test(style)) throw Error("Unsafe inline closing tag");
const values = {
  SOURCE: "https://github.com/lifteve/Antikythera/blob/" + revision,
  ICON: "data:image/svg+xml;base64," + readFileSync("site/assets/antikythera-icon.svg", "base64"),
  WASM: readFileSync("site/room.wasm", "base64"),
  STYLE: style, STYLE_HASH: hash(style),
  SCRIPT: script, SCRIPT_HASH: hash(script)
};
const html = read("index.html").replace(/\{\{([A-Z_]+)\}\}/g, (_, key) => {
  if (!Object.hasOwn(values, key)) throw Error("Unknown template field " + key);
  return values[key];
});
const out = "demo/target/pages";
mkdirSync(out, {recursive:true});
writeFileSync(out + "/index.html", html);
writeFileSync(out + "/.nojekyll", "");
// Local preview only. Production downloads the immutable source revision.
writeFileSync(out + "/terminal.py",helper);
console.log("Built " + out + "/index.html for " + revision);
