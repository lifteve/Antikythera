// Run with Node 22+ and Playwright Chromium after cargo build --locked --features mcp.
import {createRequire} from "node:module";
const {chromium} = createRequire(import.meta.url)(process.env.PLAYWRIGHT_MODULE || "playwright");
import assert from "node:assert/strict";
import {spawn, execFileSync} from "node:child_process";
import {randomBytes} from "node:crypto";
import {mkdtempSync, writeFileSync, rmSync} from "node:fs";
import {tmpdir} from "node:os";
import {resolve, join} from "node:path";
import {createServer} from "node:net";
import {once} from "node:events";
import {setTimeout as sleep} from "node:timers/promises";

const cli = resolve(process.env.CARGO_TARGET_DIR || "target","debug","antikythera");
const cwd = mkdtempSync(join(tmpdir(),"antikythera-chat-"));
const jobs = [];
const random = () => randomBytes(8).toString("hex");
async function address() {
  const server = createServer().listen(0,"127.0.0.1");
  await once(server,"listening");
  const endpoint = "127.0.0.1:" + server.address().port;
  server.close();
  return endpoint;
}
function start(bin,args) {
  const job = spawn(bin,args,{cwd,stdio:["ignore","pipe","inherit"],timeout:55000});
  jobs.push(job);
  return job;
}
async function ready(url) {
  for (let i=0;i<60;i++) {
    try { await fetch(url,{signal:AbortSignal.timeout(1000)}); return; }
    catch { await sleep(100); }
  }
  throw Error("Local service unavailable");
}

let browser;
try {
  const addr = await address();
  const relay = "http://" + addr;
  start(cli,["serve","--bind",addr,"--db","relay.sqlite"]);
  await ready(relay + "/health");
  const run = (args,input) => execFileSync(cli,["--relay",relay,...args],{cwd,input,timeout:10000,encoding:"utf8"});
  const enroll = (name,invite="room") => JSON.parse(run(["join","--invite",invite,"--profile",name,"--name",name]));
  run(["invite","--output","room"]);
  const {room} = enroll("Alice");
  enroll("Terminal");
  const ui = start(cli,["--relay",relay,"chat","--profile","Alice"]);
  const [line] = await once(ui.stdout,"data",{signal:AbortSignal.timeout(7000)});
  const link = new URL(line.toString().trim());
  const auth = "Bearer " + link.hash.slice(1);
  const probe = (origin,authorization) => fetch(link.origin+"/members",{
    method:"POST",headers:{origin,authorization},signal:AbortSignal.timeout(3000)
  });
  assert.equal((await probe(link.origin,"Bearer invalid")).status,401);
  assert.equal((await probe("https://example.invalid",auth)).status,403);
  browser = await chromium.launch();
  const page = await browser.newPage();
  page.setDefaultTimeout(12000);
  await page.goto(link.href);
  await page.getByText("Members (2)").waitFor();
  assert.equal(page.url(),link.origin+"/");
  enroll("MCP");
  await page.getByText("Members (3)").waitFor();
  assert.equal(await page.locator("#people li").count(),3);
  for (const name of ["Alice (you)", "Terminal","MCP"]) await page.locator("#people").getByText(name,{exact:false}).waitFor();
  const token = randomBytes(32).toString("hex");
  writeFileSync(join(cwd,"token"),token+"\n",{mode:0o600});
  const bind = await address();
  start(cli+"-mcp",["--relay",relay,"--room",room,"--profile","MCP","--cli",cli,
    "--token-file","token","--bind",bind,"--allow-send"]);
  const url = "http://"+bind+"/mcp";
  await ready(url);
  async function tool(name,args) {
    const response = await fetch(url,{method:"POST",headers:{
      "Content-Type":"application/json",Accept:"application/json, text/event-stream",
      "MCP-Protocol-Version":"2025-11-25",Authorization:"Bearer "+token
    },body:JSON.stringify({id:1,jsonrpc:"2.0",method:"tools/call",params:{name,arguments:args}}),
    signal:AbortSignal.timeout(12000)});
    const {result} = await response.json();
    assert(result && !result.isError);
    return result.structuredContent;
  }
  const question = "Browser "+random();
  await page.fill("input",question);
  await page.click("form button");
  await page.getByText(question,{exact:false}).waitFor();
  const received = await tool("messages_since",{after:0,limit:4});
  assert.equal(received.events[0].text,question);
  const answer = "MCP "+random();
  await tool("send_message",{text:answer});
  await page.getByText(answer,{exact:false}).waitFor();
  const transcript = run(["listen","--profile","Terminal","--room",room,"--limit","2"]);
  assert.deepEqual(transcript.trim().split("\n").map(l=>JSON.parse(l).text),[question,answer]);
  const reply = "<b>CLI</b> "+random();
  run(["send","--profile","Terminal"],reply);
  await page.getByText(reply,{exact:false}).waitFor();
  run(["invite","--output","another"]);
  enroll("Elsewhere","another");
  run(["send","--profile","Elsewhere"],"unrelated");
  const events = await tool("messages_since",{after:received.cursor,limit:5});
  assert.deepEqual(events.events.map(e=>e.text),[answer,reply]);
  await page.setViewportSize({width:375,height:720});
  assert(await page.evaluate(()=>document.documentElement.scrollWidth<=innerWidth));
  assert.equal(await page.locator("article").count(),3);
  await page.click("#toggle");
  assert(await page.isHidden("#roster"));
  console.log("PASS: authenticated local UI, late join, 3 members, browser ↔ MCP ↔ CLI, isolation, mobile");
} finally {
  await browser?.close().catch(()=>{});
  for (const job of jobs.reverse()) {
    if (job.exitCode===null && !job.signalCode) {
      const stopped = once(job,"exit");
      job.kill();
      await stopped;
    }
  }
  rmSync(cwd,{recursive:true,force:true});
}
