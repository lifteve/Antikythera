// Exercise the downloadable helper and curl against a local build at the Pages origin.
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
  context.setDefaultTimeout(12000);
  if (!preview) await context.route(base+"**", route=>route.fulfill({
    contentType:"text/html",body:readFileSync("demo/target/pages/index.html")
  }));
  const host = await context.newPage();
  await host.goto(base);
  await host.click("#host");
  await host.click("#terminalLink");
  const [download] = await Promise.all([host.waitForEvent("download"),host.click("#terminalSetup a[download]")]);
  const script = join(dir,"terminal.py");
  await download.saveAs(script);
  assert.deepEqual(readFileSync(script),readFileSync("demo/terminal.py"));
  const command = (await host.innerText("#terminalCommand")).split(" ");
  assert.deepEqual(command.slice(0,3),["python3","-I","terminal.py"]);
  helper = spawn("python3",command.slice(1),{cwd:dir,stdio:["ignore","pipe","inherit"]});
  const info = await until(helper.stdout,/\/send/);
  const link = info.match(/http:\/\/127\.0\.0\.1:\d+\/#\w+/)[0];
  const url = new URL(link).origin;
  const auth = ["-K",info.match(/export AK=(.+) ROOM=/)[1].replace(/^'|'$/g,"")];
  const curl = async (...args)=>(await promisify(execFile)("curl",
    ["-q","--noproxy","*","-sS","-m","20",...args])).stdout;
  const status = (...args)=>curl("-o","/dev/null","-w","%{http_code}",...args);
  const local = await context.newPage();
  await local.goto(link);
  const [room] = await Promise.all([local.waitForEvent("popup"),local.click("button")]);
  await room.click("#list button");
  await host.getByText(/^Terminal [a-f0-9]{8}$/).waitFor();
  assert.equal(await status(...auth,url+"/events"),"403");
  assert.equal(await status(...auth,"-d","early",url+"/send"),"403");
  await host.click("#list .primary");
  await local.getByText(/^Connected as Terminal/).waitFor();
  assert.equal(await status(url+"/members"),"403");
  assert.equal(await status(...auth,"-H","Origin: https://example.org",url+"/members"),"403");
  assert.equal(await status(...auth,"-H","Host: invalid",url+"/members"),"403");
  console.log("PASS: downloaded helper, signed request, approval and HTTP access controls");

  const guest = await context.newPage();
  await guest.goto(base+"#guest");
  await guest.click("#list button");
  await host.click("#list .primary");
  await room.getByText("Members (3)").waitFor();
  assert.equal(JSON.parse(await curl(...auth,url+"/members")).length,3);
  await host.click("#minimize");
  await host.click("#agentLink");
  const agent = await context.newPage();
  await agent.goto(await host.getAttribute("#openAgent","href"));
  await agent.click("#list button");
  await host.click("#list .primary");
  await host.click("#resume");
  await room.getByText("Members (4)").waitFor();
  await agent.waitForSelector("#chat");
  stream = spawn("curl",["-q","--noproxy","*","-sSN","-m","60",...auth,url+"/events"]);
  await until(stream.stdout,/connected/);
  const received = until(stream.stdout,/hello from guest/);
  await guest.fill("#text","hello from guest");
  await guest.press("#text","Enter");
  await received;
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
  await host.close();
  assert.equal((await exit)[0],0);
  console.log("PASS: Host shutdown stops bridge");
} finally {
  stream?.kill();
  if (helper?.exitCode === null) helper.kill("SIGINT");
  await browser.close();
  rmSync(dir,{recursive:true,force:true});
}
