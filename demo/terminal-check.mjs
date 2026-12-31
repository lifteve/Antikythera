// Test the copied command against a local preview or the simulated Pages origin.
import assert from "node:assert/strict";
import {createRequire} from "node:module";
import {readFileSync, mkdtempSync, rmSync, writeFileSync} from "node:fs";
import {tmpdir} from "node:os";
import {join} from "node:path";
import {spawn, execFile} from "node:child_process";
import {promisify} from "node:util";
import {createHash,randomBytes} from "node:crypto";
import {once} from "node:events";

const {chromium} = createRequire(import.meta.url)(process.env.PLAYWRIGHT_MODULE || "playwright");
const preview = process.env.PREVIEW_PORT;
if (preview) assert.match(preview,/^[1-9][0-9]{0,4}$/);
const base = preview ? "http://127.0.0.1:" + preview + "/" : "https://lifteve.github.io/Antikythera/";
const dir = mkdtempSync(join(tmpdir(),"antikythera-terminal-"));
const browser = await chromium.launch();
let helper, stream;
function until(output, pattern) {
  return new Promise((resolve,reject) => {
    let seen = "";
    const timer = setTimeout(()=>reject(Error("Missing output: "+pattern)),12000);
    output.on("data",function read(chunk) {
      seen += chunk;
      if (!pattern.test(seen)) return;
      clearTimeout(timer);
      output.off("data",read);
      resolve(seen);
    });
  });
}
try {
  const context = await browser.newContext({reducedMotion:"reduce"});
  context.setDefaultTimeout(15000);
  if (!preview) await context.grantPermissions(["local-network-access"],{origin:new URL(base).origin});
  if (!preview) await context.route(base+"**", route=>route.fulfill({
    contentType:"text/html",body:readFileSync("demo/target/pages/playground/index.html")
  }));
  await context.addInitScript(() => {
    Object.defineProperty(navigator,"clipboard",{value:{writeText(value) { window.copied = value; }}});
  });
  const host = await context.newPage();
  host.on("pageerror",err=>console.error(err.message));
  host.on("console",m=>{if (/CORS|Private Network|Content Security|local network/i.test(m.text())) console.error(m.text().slice(0,180));});
  const response = await host.goto(base+"playground/");
  assert((await response.body()).equals(readFileSync("demo/target/pages/playground/index.html")));
  await host.click("#host");
  await host.click("#terminalLink");
  const command = await host.evaluate(()=>window.copied);
  assert(command === await host.textContent("#terminalCommand"));
  const [,origin,port,secret] = command.match(/'([^' ]+) (\d+) ([a-f0-9]{64})'/);
  assert.equal(origin,new URL(base).origin);
  assert(command.includes(createHash("sha256").update(readFileSync("demo/terminal.py")).digest("hex")));
  if (preview || process.argv.includes("--pinned")) {
    // Run the generated loader without interpolating browser text into a shell.
    const match = /^AK_PAIR='[^']+' python3 -I -c '([^']+)'$/.exec(command);
    assert(match && (!preview || match[1].includes(base+"terminal.py")));
    helper = spawn("python3",["-I","-c",match[1]],{
      cwd:dir,stdio:["pipe","pipe","inherit"],env:{...process.env,AK_PAIR:[origin,port,secret].join(" ")}
    });
  } else {
    helper = spawn("python3",["-I","demo/terminal.py",[origin,port,secret].join(" ")],{stdio:["pipe","pipe","inherit"]});
  }
  const info = await until(helper.stdout,/\/send/);
  const url = "http://127.0.0.1:"+port;
  const auth = ["-K",info.match(/export AK=(.+) ROOM=/)[1].replace(/^'|'$/g,"")];
  const curl = async (...args)=>(await promisify(execFile)("curl",
    ["-q","--noproxy","*","-sS","-m","20",...args])).stdout;
  const status = (...args)=>curl("-o","/dev/null","-w","%{http_code}",...args);
  await host.getByText(/^Terminal [a-f0-9]{8}$/).waitFor();
  assert.equal(await status(...auth,url+"/events"),"403");
  assert.equal(await status(...auth,"-d","early",url+"/send"),"403");
  assert.equal(context.pages().length,1);
  if (process.argv.includes("--decline")) {
    const stopped = once(helper,"exit",{signal:AbortSignal.timeout(12000)});
    await host.click("#list button:not(.primary)");
    assert.equal((await stopped)[0],0);
    assert.equal(await host.locator("#list li").count(),0);
    console.log("PASS: declining the signed request stops the helper");
  } else {
    const approved = until(helper.stdout,/Approved Terminal/);
    await host.click("#list .primary");
    await approved;
    helper.stdin.write("interactive hello\n");
    await host.getByText("interactive hello").waitFor();
    assert.equal(await status(url+"/members"),"403");
    assert.equal(await status(...auth,"-H","Origin: https://example.org",url+"/members"),"403");
    assert.equal(await status(...auth,"-H","Host: invalid",url+"/members"),"403");
    console.log("PASS: single Host tab, signed request, approval and HTTP access controls");

    const guest = await context.newPage();
    await guest.goto(base+"playground/#guest");
    await guest.click("#list button");
    await host.click("#list .primary");
    await host.getByText("Members (3)").waitFor();
    assert.equal(JSON.parse(await curl(...auth,url+"/members")).length,3);
    await host.click("#minimize");
    await host.click("#agentLink");
    const agent = await context.newPage();
    await agent.goto(await host.getAttribute("#openAgent","href"));
    await agent.click("#list button");
    await host.click("#list .primary");
    await host.click("#resume");
    await host.getByText("Members (4)").waitFor();
    await agent.waitForSelector("#chat");
    stream = spawn("curl",["-q","--noproxy","*","-sSN","-m","60",...auth,url+"/events"]);
    await until(stream.stdout,/connected/);
    const received = until(stream.stdout,/hello from guest/);
    const printed = until(helper.stdout,/hello from guest/);
    await guest.fill("#text","hello from guest");
    await guest.press("#text","Enter");
    await received;
    await printed;
    const fromAgent = until(stream.stdout,/hello from agent/);
    await agent.evaluate(()=>window.antikythera.send("hello from agent"));
    await fromAgent;
    await curl(...auth,"-f","--data-binary","hello from curl",url+"/send");
    for (const page of [guest,host,agent]) await page.getByText("hello from curl").waitFor();
    console.log("PASS: live SSE from Guest and Agent, curl POST to all three peers");

    const input = randomBytes(11*1024*1024);
    const hash = data=>createHash("sha256").update(data).digest("hex");
    writeFileSync(join(dir,"sample.bin"),input);
    await curl(...auth,"-f","--data-binary","@"+join(dir,"sample.bin"),url+"/files?name=sample.bin");
    await host.click(".receive");
    const [saved] = await Promise.all([host.waitForEvent("download"),host.click(".file a[download]")]);
    assert.equal(hash(readFileSync(await saved.path())),hash(input));
    assert.deepEqual(await agent.evaluate(()=>window.antikythera.files()),[]);
    assert.equal(await status(...auth,"-d","x",url+"/files?name=..%2Fbad"),"400");
    const event = until(stream.stdout,/"type": "file"/);
    await guest.setInputFiles("#file",{name:"reply.bin",mimeType:"application/octet-stream",buffer:input});
    await guest.click('button[aria-label="Send"]');
    await event;
    const [file] = JSON.parse(await curl(...auth,"-f",url+"/files"));
    assert.equal(file.name,"reply.bin");
    await curl(...auth,"-f","-o",join(dir,"out.bin"),url+"/files/"+file.id);
    assert.equal(hash(readFileSync(join(dir,"out.bin"))),hash(input));
    console.log("PASS: 11 MiB, two chunks both directions, matching SHA-256");
    const exit = once(helper,"exit",{signal:AbortSignal.timeout(12000)});
    if (process.argv.includes("--disconnect")) {
      const options = host.getByRole("button",{name:"Terminal online, connection options"});
      const disconnect = host.getByRole("button",{name:"Disconnect",exact:true});
      assert.equal(await guest.locator("button.badge").count(),0);
      assert.equal(await disconnect.isVisible(),false);
      await options.click();
      const badge = await options.boundingBox();
      const menu = await host.locator(".terminal-menu").boundingBox();
      assert(Math.abs(menu.x + menu.width - badge.x - badge.width) < 1);
      await disconnect.waitFor();
      await host.keyboard.press("Escape");
      await disconnect.waitFor({state:"hidden"});
      await options.press("Enter");
      await disconnect.click();
      await host.locator("#offline").getByText(/^Terminal /).waitFor();
    } else await host.close();
    assert.equal((await exit)[0],0);
    console.log("PASS: Host stops bridge");
  }
} finally {
  stream?.kill();
  if (helper?.exitCode === null) helper.kill("SIGINT");
  await browser.close();
  rmSync(dir,{recursive:true,force:true});
}
