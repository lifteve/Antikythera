// Optional browser integration test from the repository root after demo/build.mjs.
import {createRequire} from "node:module";
import assert from "node:assert/strict";
import {readFileSync} from "node:fs";
import {randomBytes,createHash} from "node:crypto";

const {chromium} = createRequire(import.meta.url)(process.env.PLAYWRIGHT_MODULE || "playwright");
const url = "https://lifteve.github.io/Antikythera/?v=9";
const browser = await chromium.launch();
try {
  const context = await browser.newContext({reducedMotion:"reduce"});
  context.setDefaultTimeout(12000);
  if (!process.argv.includes("--live")) {
    await context.route("https://lifteve.github.io/Antikythera/**", route =>
      route.fulfill({contentType:"text/html", body:readFileSync("demo/target/pages/index.html")}));
  }
  await context.addInitScript(() => {
    Object.defineProperty(navigator,"clipboard",{value:{writeText(value) { window.copied = value; }}});
  });
  const host = await context.newPage();
  await host.goto(url);
  await host.click("#host");
  const setup = host;
  await host.click("#agentLink");
  assert.equal(await host.locator("#echo").count(),0);
  assert.equal(context.pages().length,1);
  const agents = [];
  for (const mode of ["decline","text","files"]) {
    if (mode === "files") {
      await host.click("#minimize");
      await host.click("#agentLink");
    }
    await setup.setChecked("#agentFiles",mode === "files");
    const link = await setup.getAttribute("#openAgent","href");
    assert((await setup.innerText("#command")).includes(link));
    assert.equal(await host.evaluate(() => window.copied),await host.innerText("#command"));
    assert.equal(context.pages().length,agents.length + 1);
    if (mode === "files") await host.click("#resume");
    const tab = await context.newPage();
    await tab.goto(link);
    await tab.waitForFunction(() => window.antikythera.status().state === "ready");
    await tab.evaluate(() => window.antikythera.request());
    await tab.waitForFunction(() => window.antikythera.status().id);
    for (const method of ["messages","members","files","send","download"]) {
      await assert.rejects(tab.evaluate(m => window.antikythera[m]("test"),method),/not approved/);
    }
    if (mode === "decline") {
      await host.click("#list button:not(.primary)");
      await tab.waitForFunction(() => window.antikythera.status().state === "closed");
      await tab.close();
      continue;
    }
    if (mode === "files") await host.getByText(/Agent with files [a-f0-9]{8}/).waitFor();
    await host.locator("#list .pending").waitFor();
    await host.click("#list .primary");
    await tab.waitForFunction(() => window.antikythera.status().state === "approved");
    agents.push(tab);
  }
  const [text,files] = agents;
  assert.equal(await files.evaluate(() => window.antikythera.members().length),3);
  await text.evaluate(() => window.antikythera.send("hello host"));
  await host.getByText("hello host",{exact:false}).waitFor();
  await host.fill("#text","hello agent");
  await host.press("#text","Enter");
  await files.waitForFunction(() => window.antikythera.messages().some(m => m.text === "hello agent"));
  await host.locator("#participants .online").nth(2).waitFor();
  const sent = host.locator(".mine .lock");
  await sent.click();
  await files.locator(".bubble .lock").last().click();
  assert.equal(await host.innerText(".mine pre"), await files.locator(".bubble pre").last().innerText());
  assert.equal(await host.isVisible(".mine .plain"),false);
  assert.equal(await host.isVisible(".bubble:not(.mine) .plain"),true);
  await sent.click();
  assert.equal(await host.innerText(".mine .plain"),"hello agent");
  const input = randomBytes(21 * 1024 * 1024);
  await host.setInputFiles("#file",{name:"test.bin",mimeType:"application/octet-stream",buffer:input});
  await host.click('button[aria-label="Send"]');
  await files.waitForFunction(() => window.antikythera.files().length);
  const [offer] = await files.evaluate(() => window.antikythera.files());
  assert.equal(offer.name,"test.bin");
  assert.equal(offer.size,input.length);
  assert.deepEqual(await text.evaluate(() => window.antikythera.files()),[]);
  await assert.rejects(text.evaluate(id => window.antikythera.download(id),offer.id),/Unavailable/);
  await files.click(".file .lock");
  assert.equal(await files.isVisible(".receive"),false);
  assert.match(await files.innerText(".file pre"),/^To [a-f0-9]{8}\n[a-f0-9]+/);
  await files.click(".file .lock");
  const [saved] = await Promise.all([files.waitForEvent("download"),
    files.evaluate(id => window.antikythera.download(id),offer.id)]);
  const hash = bytes => createHash("sha256").update(bytes).digest("hex");
  assert.equal(hash(readFileSync(await saved.path())),hash(input));
  assert.equal(saved.suggestedFilename(),offer.name);
  await files.evaluate(() => window.antikythera.leave());
  await host.locator("#offline .offline").waitFor();
  await host.getByText("Members (2)").waitFor();
  await assert.rejects(files.evaluate(() => window.antikythera.messages()),/not approved/);
  console.log("PASS: agent approval, denial, group chat, text-only exclusion, 21 MiB download SHA-256 and leave");
} finally {
  await browser.close();
}
