// Optional browser integration test, run from the repo root after demo/build.mjs.
import {createRequire} from "node:module";
import assert from "node:assert/strict";
import {createHash, randomBytes} from "node:crypto";
import {dirname} from "node:path";
import {readFileSync, unlinkSync, rmdirSync, statSync} from "node:fs";
import {spawn} from "node:child_process";
import {setTimeout as delay} from "node:timers/promises";

const {chromium} = createRequire(import.meta.url)(process.env.PLAYWRIGHT_MODULE || "playwright");
const url = "https://lifteve.github.io/Antikythera/?v=8";
const browser = await chromium.launch();
const jobs = [];

async function until(predicate) {
  for (let i = 0; i < 100; i++) {
    if (predicate()) return;
    await delay(100);
  }
  throw Error("Timed out waiting for the agent");
}

try {
  const context = await browser.newContext();
  context.setDefaultTimeout(10000);
  if (!process.argv.includes("--live")) {
    await context.route("https://lifteve.github.io/Antikythera/**", route =>
      route.fulfill({contentType:"text/html", body:readFileSync("demo/target/pages/index.html")}));
  }
  const host = await context.newPage();
  await host.goto(url);
  await host.click("#host");
  const setup = await context.newPage();
  await setup.goto(url);
  await setup.click("#agent");
  await setup.click("#list button");
  let command = await setup.textContent("#command");
  assert.match(command, /^node demo\/agent\.mjs [0-9a-f]{64}$/);

  for (const mode of ["decline","text","files"]) {
    const decline = mode === "decline";
    const files = mode !== "text";
    await setup.setChecked("#agentFiles",files);
    const launch = await setup.textContent("#command");
    assert.equal(launch,command + (files ? " --files" : ""));
    const job = spawn(process.execPath, launch.split(" ").slice(1), {timeout:60000});
    jobs.push(job);
    let output = "", diagnostics = "";
    job.stderr.on("data", data => diagnostics += data);
    job.stdout.on("data", data => output += data);
    await until(() => /#[a-f0-9]{64}/.test(diagnostics));
    const link = diagnostics.match(/http:\/\/127\.0\.0\.1:\d+\/#[a-f0-9]{64}/)[0];
    const local = await context.newPage();
    await local.goto(link);
    assert(!local.url().includes("#"));
    assert.equal((await fetch(new URL(link).origin + "/sync", {method:"POST"})).status,403);
    const [agent] = await Promise.all([context.waitForEvent("page"),local.click("button")]);
    await host.waitForSelector("#list li");
    assert.match(await host.innerText("#list"), /Agent/);
    await until(() => output.includes('"pending"'));
    job.stdin.write("BEFORE\n/files\n");
    await until(() => output.includes('"rejected"'));
    assert(!output.includes('"files"'));
    if (files) assert.match(await host.innerText("#list"), /Agent with files/);
    if (decline) {
      await host.click("#list button:not(.primary)");
      await until(() => job.exitCode !== null);
      assert(!output.includes('"approved"'));
      await local.close();
      await agent.close();
      continue;
    }
    await host.click("#list .primary");
    await until(() => output.includes('"approved"'));
    assert.match(await host.innerText("#participants"), /Agent/);
    assert.equal(await host.isDisabled("#attach"),!files);
    await host.fill("#text","browser test");
    await host.press("#text","Enter");
    await until(() => output.includes("browser test"));
    job.stdin.write("local reply\n");
    await host.getByText("local reply",{exact:false}).waitFor();
    await until(() => output.includes('"sent"'));
    assert(!(await host.innerText("#log")).includes("BEFORE"));
    const [guest] = await Promise.all([context.waitForEvent("page"),host.click("#inviteMore")]);
    await guest.click("#list button");
    await host.click("#requests .primary");
    await guest.waitForSelector("dialog[open]");
    await guest.fill("#text","third participant");
    await guest.press("#text","Enter");
    await until(() => output.includes("third participant"));
    const input = randomBytes(21 * 1024 * 1024);
    await host.setInputFiles("#file",{name:"test.bin",mimeType:"application/octet-stream",buffer:input});
    await host.click('button[aria-label="Send"]');
    await guest.waitForSelector(".receive");
    job.stdin.write("/files\n");
    if (files) {
      await until(() => output.includes('"attachment"'));
      job.stdin.write("/files\n");
      const events = () => output.trim().split("\n").map(line => JSON.parse(line));
      await until(() => events().some(e => e.type === "files" && e.files.length));
      const [offer] = events().find(e => e.files?.length).files;
      assert.equal(offer.name,"test.bin");
      assert.equal(offer.size,input.length);
      assert.match(offer.sender,/^[a-f0-9]{64}$/);
      job.stdin.write("/download ../../bad\n");
      await until(() => output.includes("Unavailable or busy"));
      assert(!output.includes('"downloaded"'));
      job.stdin.write("/download " + offer.id + "\n");
      await until(() => output.includes('"downloaded"'));
      const result = events().find(e => e.type === "downloaded");
      try {
        assert.equal(result.id,offer.id);
        assert.equal(statSync(result.path).mode & 0o777,0o600);
        assert.equal(result.sha256,createHash("sha256").update(input).digest("hex"));
        assert(readFileSync(result.path).equals(input));
      } finally {
        unlinkSync(result.path);
        rmdirSync(dirname(result.path));
      }
      job.stdin.write("/files\n");
      await until(() => events().at(-1).files?.length === 0);
    } else {
      await until(() => output.includes("File access disabled"));
      assert(!output.includes("test.bin"));
    }
    console.log("PASS",mode,await host.innerText("#count"));
    await agent.click("#cancel");
    await host.getByText("Members (2)").waitFor();
    await guest.click("#leave");
    await host.getByText("Members (1)").waitFor();
    await guest.close();
    if (!files) {
      await host.click("#leave");
      await setup.click("#list button");
      command = await setup.textContent("#command");
    }
    await until(() => job.exitCode !== null);
  }
  console.log("PASS: denial, approval, two-way stdio, group text, text-only exclusion, file listing, 21 MiB download, SHA-256 and disconnect");
} finally {
  for (const job of jobs) if (job.exitCode === null) job.kill();
  await browser.close();
}
