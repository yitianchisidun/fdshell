"""Offline interaction checks using synthetic data and an isolated Edge profile."""

import json
import sys
from pathlib import Path

from playwright.sync_api import sync_playwright

sys.stdout.reconfigure(encoding="utf8")
root = Path(__file__).resolve().parents[2] / "docs"
with sync_playwright() as api:
    b = api.chromium.launch(channel="msedge")
    p = b.new_page(locale="zh-CN", viewport={"width": 1440, "height": 875})
    errors = []
    p.on("pageerror", lambda e: errors.append(str(e)))
    p.on(
        "console", lambda e: errors.append(e.text[:160]) if e.type == "error" else None
    )
    p.on("dialog", lambda d: d.accept())
    p.set_default_timeout(4000)
    q = p.locator
    press = p.keyboard.press

    def click(sel):
        q(sel).click()

    def tab(i):
        p.evaluate("i=>switchTo(services[i])", i)

    def snap(name):
        p.mouse.move(0, 0)
        p.screenshot(animations="disabled", path=root / "preview" / (name + ".png"))

    def page(name):
        q("#objectMenu button").filter(has_text=name).click()

    p.add_init_script(
        "Object.defineProperty(navigator,'clipboard',{value:{writeText:async t=>{window.mockCopied=t}}});"
    )
    p.goto((root / "prototype.html").as_uri())
    tab(0)
    click("#peekDDL")
    click("#copySQL")
    assert "CREATE TABLE" in p.evaluate("window.mockCopied")
    assert (
        q("#copySQL svg[data-kind=check]").is_visible() and not q("#run").is_visible()
    )
    click("#designTable")
    assert not q("dialog[open]").count()
    snap("designer")
    click('[data-page="SQL 预览"]')
    assert "CREATE TABLE" in q(".design-body").inner_text()
    assert not q(".design-body button.primary").count() and q("#saveTable").is_hidden()
    click("#copyDraftSQL")
    assert q("#copyDraftSQL svg[data-kind=check]").is_visible()
    click('[data-page="字段"]')
    assert q("#saveTable").is_disabled()
    q("#tabs .tab .close").last.click()
    click("#peekDDL")
    click("#dataMenu")
    page("Mock")
    assert q("#dataBody button").last.is_disabled()
    q("#dataBody input").first.fill("5")
    assert not q("dialog[open]").count()
    snap("mock")
    with p.expect_download() as down:
        q("#dataBody button").first.click()
    generated = down.value.path().read_bytes()
    assert len(json.loads(generated)) == 5
    with p.expect_download() as down:
        q("#dataBody button").nth(1).click()
    csv = down.value.path().read_bytes()
    assert b"order_id" in csv
    click("#tabs .tab.active .close")
    click(".leaf.current .more")
    click("#editProfile")
    q("#secret").fill("test-example-not-a-secret")
    q("#remember").check()
    click("#protect")
    click("#apply")
    press("Control+Shift+e")
    assert q("#remember").is_checked() and not q("#secret").input_value()
    click("#revealSecret")
    p.wait_for_function("()=>$('secret').type==='text'")
    assert q("#secret").input_value()=="test-example-not-a-secret"
    click("#revealSecret")
    assert not q("#secret").input_value()
    old_host=q("#hostname").input_value()
    q("#hostname").fill("another.example")
    q("#hostname").fill(old_host)
    assert q("#remember").is_checked()
    click("#apply")
    press("Control+Shift+e")
    assert q("#remember").is_checked()
    q("#remember").uncheck()
    click("#apply")
    press("Control+Shift+e")
    assert not q("#remember").is_checked()
    click("#cancel")
    assert "test-example-not-a-secret" not in p.evaluate(
        "JSON.stringify([localStorage,services,mcpCalls])"
    )
    click("#dataMenu")
    page("导入")

    def upload():
        q("#dataBody input[type=file]").set_input_files(
            dict(name="data.csv", mimeType="text/csv", buffer=csv)
        )

    upload()
    q("#dataBody button").last.click()
    assert q("#result tbody tr").count() == 29
    click("#dataMenu")
    page("导入")
    upload()
    p.wait_for_function("()=>$('dataMessage').textContent.includes('重复')")
    click("#tabs .tab.active .close")
    q("#result tbody tr").last.locator("td").nth(2).dblclick()
    q(".editing-cell input").fill("testregion")
    snap("data-editor")
    press("Enter")
    assert "testregion" in q("#result").inner_text()
    click("#undoLine")
    assert "testregion" not in q("#result").inner_text()
    click("#insertLine")
    assert q(".adding input").count() == 6
    press("Escape")
    assert q("#result tbody tr").count() == 29
    rows = q("#result tbody tr")
    rows.last.click(button="right")
    assert q("#objectMenu button").all_inner_texts() == [
        "编辑数据",
        "导入",
        "导出",
        "Mock",
    ]
    press("Escape")
    rows.last.click()
    rows.nth(27).click(modifiers=["Shift"])
    click("#deleteSelection")
    snap("delete-confirm")
    click("#abortDelete")
    assert rows.count() == 29
    click("#deleteSelection")
    click("#commitDelete")
    assert rows.count() == 27
    assert not q("#objects #newTable").count()
    q("#dbNode").click(button="right")
    snap("database-menu")
    click("#newTable")
    q("#tableName").fill("test_orders")
    click("#addField")
    q("#dbNode").press("Shift+F10")
    click("#newTable")
    assert q("#tabs .tab").count() == 3
    tab(3)
    q("#terminalInput").fill("untouched")
    q("#tabs .tab").nth(1).locator("button").first.click()
    assert q("#tableName").input_value() == "test_orders"
    assert q(".design-body table tbody tr").count() == 2
    click('[data-page="SQL 预览"]')
    snap("draft-ddl")
    click('[data-page="字段"]')
    click("#saveTable")
    assert (
        "test_orders" in q("#tabs .active").inner_text() and q("#primary").is_hidden()
    )
    click("#insertLine")
    q(".adding input").first.fill("13")
    q(".adding input").last.fill("text")
    click("#saveLine")
    assert q("#result tbody tr").count() == 1
    click("#designTable")
    click("#addField")
    click("#saveTable")
    assert q("#result tbody tr").count() == 1
    click("#peekDDL")
    assert "field_3" in q("#primary").inner_text()
    assert " B" in q("#stats").inner_text()
    tab(1)
    p.evaluate("selectItem(0)")
    assert q("#result .value-text").count() == 3
    assert (
        q("#caption .key-separator").count() == 1
        and q("#caption .key-name").text_content() == "catalog:featured"
    )
    click("#keyCopy")
    assert p.evaluate("window.mockCopied") == "catalog:featured"
    assert q("#redisConsole").is_hidden()
    p.wait_for_timeout(1500)
    snap("redis-string")
    p.evaluate("selectItem(3)")
    click("#keyCopy")
    assert p.evaluate("window.mockCopied") == "shop:cart:items"
    p.evaluate("selectItem(0)")
    click("#library")
    assert q("#libScope [aria-pressed=true]").inner_text() == "Redis"
    box = q("#libraryPanel").bounding_box()
    for kind in ("personal", "popular", "builtin", "all"):
        click(f"#libKinds [data-lib={kind}]")
        assert q("#libraryPanel").bounding_box() == box
    click("#newNote")
    assert q("#libDetail select").input_value()=="personal"
    assert not q("#libSearch").is_visible()
    snap("personal-note")
    assert q("#libraryPanel").bounding_box() == box
    click("#libraryClose")
    click("#library")
    assert q("#libSearch").is_visible() and not q("#libDetail textarea").count()
    area = q("#libDetail .sql-preview:has(#copyReference)").bounding_box()
    copy = q("#copyReference").bounding_box()
    assert (
        0 <= area["width"] + area["x"] - copy["x"] - copy["width"] <= 12
        and 0 <= copy["y"] - area["y"] <= 12
    )
    click("#copyReference")
    assert q("#copyReference svg[data-kind=check]").is_visible()
    q("#libSearch").fill("HGET")
    click("#libScope [data-scope=all]")
    assert q("#libSearch").input_value() == "HGET"
    click("#libraryClose")
    print(
        "PASS readonly, seed data, CSV/JSON, duplicate rejection, CRUD, table design, password mode, removal"
    )
    tab(3)
    click("#showFiles")
    assert not q("#filesPane").is_visible()
    assert p.evaluate("""()=>{const tools=[...document.querySelectorAll('#quickFiles button')];
        return tools.length===4 && tools.every(b=>Math.abs(b.offsetHeight-30)<1 && Math.abs(b.offsetWidth-30)<1 && b.querySelector("svg"))}""")
    click("#quickJobs")
    assert q("#queueEmpty").is_visible()
    click("#transferClose")
    click("#quickCopy")
    assert q("#feedback").inner_text()=="已复制"
    assert p.evaluate("window.mockCopied===$('remotePath').value")
    snap("feedback")
    click("#quickSend")
    assert q("#uploadFolderHere").is_visible() and q("#uploadHere").is_visible()
    p.keyboard.press("Escape")
    p.evaluate("""()=>{
      const data=new DataTransfer();
      data.items.add(new File(["body"],"work.PDF"));
      const target=$('primary');
      activeTab.cwd='/srv/app/assets';
      for(const type of ['dragover','drop'])target.dispatchEvent(new DragEvent(type,{dataTransfer:data,bubbles:true,cancelable:true}));
    }""")
    p.wait_for_function("jobs.length===1 && jobs[0].path==='/srv/app/assets'")
    assert not q("#filesPane").is_visible()
    click("#quickJobs")
    assert q('#jobs article svg[data-kind="pdf"]').count()==1
    p.evaluate("jobs[0].progress=99;activeTab.cwd='/srv/app'")
    q("#jobs .audit-good").wait_for()
    click("#purgeJobs")
    click("#transferClose")
    p.evaluate("current.files.set('/srv/app/assets', current.files.get('/srv/app/assets').filter(row=>row[0]!=='work.PDF'))")

    p.evaluate("()=>{delete window.mockCopied; $('feedback').hidePopover()}")
    click("#showFiles")
    assert q("#filesPane").is_visible()
    assert not q("main > footer").is_visible()
    p.evaluate("browse('/proc/self')")
    assert q('#result [data-node="link"]').count() == 2
    assert not q('#result [title="符号链接"]').count()
    assert p.evaluate("""() => {
        const samples=['.env.production','settings.toml','a.yaml','a.json','a.sh','a.ts','main.go','a.docx','a.xlsx','a.csv','a.log','Dockerfile','a.py','a.java'];
        return new Set(samples.map(n=>fileMark(n,false).dataset.kind)).size===samples.length &&
          [...suffixes.keys()].every(n=>fileMark(n.startsWith("@")?n.slice(1):"test."+n,false).querySelector("text,image,path[d]:not([d='undefined'])"));
    }""")
    p.evaluate("""() => {
        const panel=document.createElement('div');
        panel.id="iconReview";
        panel.style.cssText="display:grid;grid-template-columns:repeat(4,1fr);gap:18px 20px;position:fixed;top:20px;left:20px;z-index:9999;background:var(--bg);color:var(--ink);padding:26px;width:710px";
        for(const name of ['.env.local','Cargo.toml','compose.yml','app.json','Dockerfile','setup.sh','access.log','README.md','server.go','main.rs','app.ts','main.py','nginx.conf','schema.sql','cert.pem','project.zip','data.csv','report.xlsx','brief.docx','slides.pptx','photo.png','file.pdf','audio.mp3','video.mp4']){
          const item=document.createElement('div'), glyph=fileMark(name,false);
          item.style.cssText="display:flex;align-items:center;gap:8px;font-size:14px";
          glyph.style.cssText="width:19px;height:19px";
          item.append(glyph,document.createTextNode(name));panel.append(item);
        }
        document.body.append(panel);
    }""")
    p.wait_for_function("document.querySelectorAll('#iconReview image').length >= 10")
    q("#iconReview").screenshot(path=root / "preview" / "file-icons.png")
    p.evaluate("document.getElementById('iconReview').remove()")
    q('#result button[aria-label="cwd"]').dblclick()
    assert q("#remotePath").input_value() == "/srv/app"
    p.evaluate("""() => {
        const prev=window.open;
        window.open=()=>null;
        const entry=["large.txt","96 KB","a".repeat(16383)+"🌏"+"b".repeat(82000),"rw-r--r--"];
        entries("/srv/app").push(entry);
        try {openFileText("/srv/app",entry)}finally{window.open=prev}
    }""")
    click("#pageForward")
    q("#fileText").fill("中间内容")
    assert q("#pageBack").is_disabled() and q("#pageForward").is_disabled()
    press("Control+s")
    assert p.evaluate("""()=>entries('/srv/app').at(-1)[2]==='a'.repeat(16383)+'🌏中间内容'+'b'.repeat(82000-16383)""")
    click("#dismissFloating")
    p.evaluate("entries('/srv/app').pop(); displayFiles()")
    click("#terminalInput")
    q("#terminalInput").fill("vi README.md")
    press("Enter")
    assert q("#consoleLog.alternate").is_visible()
    assert p.evaluate("Math.abs($('primary').clientHeight-$('consoleLog').offsetHeight)<2")
    press("Escape")
    assert q("#terminalInput").is_visible()
    p.evaluate("""()=>{
        const dt=new DataTransfer()
        dt.items.add(new File(['data'],'one.txt'))
        const area=$('filesPane')
        area.dispatchEvent(new DragEvent('dragover',{dataTransfer:dt,bubbles:true,cancelable:true}))
        area.dispatchEvent(new DragEvent('drop',{dataTransfer:dt,bubbles:true,cancelable:true}))
        }""")
    assert not q("#dropReview").count()
    p.wait_for_function("jobs.length===1")
    assert p.evaluate("jobs[0].name==='one.txt' && jobs[0].path==='/srv/app'")
    p.evaluate("""()=>{
      const file={isFile:true,name:'foo.txt',file:ok=>ok({size:101})};
      function folder(name,entries){return {isDirectory:true,name,createReader:()=>({readEntries:ok=>ok(entries.splice(0,1))})}}
      const root=folder('docs',[file,folder('nested',[file])])
      const dataTransfer={types:['Files'],files:[],items:[{kind:'file',webkitGetAsEntry:()=>root}]}
      const row=document.querySelector('[data-drop-path="/srv/app/assets"]');
      for(const type of ['dragover','drop']){
        const ev=new Event(type,{bubbles:true,cancelable:true});
        Object.defineProperty(ev,'dataTransfer',{value:dataTransfer});
        row.dispatchEvent(ev)
      }
    }""")
    assert not q("#dropReview").count()
    p.wait_for_function("jobs.length===2")
    assert p.evaluate(
        "jobs[1].path==='/srv/app/assets' && jobs[1].count===2 && jobs[1].size*1048576===202"
    )
    assert not q("dialog[open]").count()
    click("#transfers")
    assert q("#jobs article[data-running]").count() == 2
    assert p.evaluate("getComputedStyle($('transfers')).color===getComputedStyle(document.querySelector('#jobs article .progress div')).backgroundColor")
    assert p.evaluate("fileMark('app.EXE',false).dataset.kind==='app' && fileMark('readme.md',false).dataset.kind==='markdown' && fileMark('dir.zip',true).dataset.kind==='folder'")
    snap("ssh-drop")
    p.evaluate("jobs.forEach(job => job.progress=99)")
    q("#transfers.audit-good").wait_for()
    assert not q("#jobs article[data-running]").count()
    assert p.evaluate("getComputedStyle($('transfers'),'::before').animationName==='none'")
    click("#purgeJobs")
    click("#transferClose")
    p.evaluate("current.files.set('/srv/app/assets', current.files.get('/srv/app/assets').filter(row=>row[0]!=='work.PDF'))")

    click("#directoryUsage")
    click("#directoryUsage")
    assert "已取消" in q("#directoryUsage").inner_text()
    click("#directoryUsage")
    p.wait_for_function("()=>$('directoryUsage').textContent.includes('KiB')")
    assert "6 个文件" in q("#directoryUsage").inner_text()
    before = p.evaluate("jobs.length")
    with p.expect_file_chooser() as picked:
        click("#directoryUpload")
        click("#uploadHere")
    picked.value.set_files(
        [dict(name=f"item-{i}.txt", mimeType="text/plain", buffer=b"x") for i in range(2)]
    )
    assert not q("#dropReview").count() and p.evaluate("jobs.length") == before + 2
    p.evaluate("jobs.forEach(job => job.progress=99)")
    q("#transfers.audit-good").wait_for()
    click("#transfers")
    click("#purgeJobs")
    click("#transferClose")
    p.evaluate("current.files.set('/srv/app/assets', current.files.get('/srv/app/assets').filter(row=>row[0]!=='work.PDF'))")

    p.evaluate("enqueue(destination(),[{name:entries('/srv/app').find(r=>r[1]!=='—'&&!r[4])[0],size:3}]) && true")
    click("#fileConflict button:first-of-type")
    assert p.evaluate("jobs.length") == before
    with p.expect_file_chooser() as files:
        click("#directoryActions")
        click("#uploadHere")
    files.value.set_files(
        dict(
            name="archive.zip",
            mimeType="application/octet-stream",
            buffer=b"a" * 4194304,
        )
    )
    assert not q("dialog[open]").count()
    assert p.evaluate("jobs.length") == before + 1
    assert q("#transferFooter #transfers").is_visible()
    snap("upload-picker")
    click("#transfers")
    p.wait_for_timeout(700)
    assert not q("#transfers").inner_text()
    assert q("#transfers svg").count()==1
    assert p.evaluate("()=>$('transferPanel').getBoundingClientRect().bottom <= $('transfers').getBoundingClientRect().top")
    snap("transfer")
    click("#transferClose")
    p.evaluate("fault('连接中断。请检查网络，原内容已保留。')")
    click("#transfers")
    assert "已中断" in q("#jobs").inner_text()
    assert q("#transfers.audit-failed").is_visible()
    assert p.evaluate("getComputedStyle($('transfers'),'::before').animationName==='none'")
    click("#transferClose")
    assert "Ubuntu" in q("#consoleLog").inner_text()
    q("#primary").click(button="right")
    click("#reconnectTerminal")
    assert q("#terminalInput").is_visible()
    p.evaluate("fault('连接中断。请检查网络，原内容已保留。')")
    press("x")
    assert q("#sshClosed").is_visible() and not q("#sshClosed button").count()
    press("Enter")
    assert q("#terminalInput").input_value() == ""
    click("#transfers")
    q("#jobs button").first.click()
    q("#jobs button").last.click()
    assert "已取消" in q("#jobs").inner_text()
    click("#transferClose")
    click("#activity")
    click("#events")
    assert not q("dialog[open]").count()
    assert q("#activityTable tbody tr").count() == 0
    assert q("#clearAudit").is_disabled()
    assert "暂无 MCP 调用记录" in q("#activityTable").inner_text()
    click("#sessions")
    assert "暂无 MCP 客户端" in q("#activityTable").inner_text()
    click("#events")
    assert p.evaluate("""() => [
        ["Codex","fdshell_status","MCP","成功"],
        ["Codex","fdshell_sql_summary","MySQL","成功"],
        ["Agent","fdshell_redis_summary","Redis","已拒绝"],
        ["Codex","fdshell_ssh_metrics","SSH","成功"]
    ].every(([client,tool,type,result]) => previewMcpCall({client,tool,type,result}))""")
    p.wait_for_function("() => !auditFrame")
    assert q("#activityTable tbody tr").count() == 4
    assert not q("#activityTable [title]").count()
    assert q("#auditDetail").is_hidden()
    q("#activityTable .audit-action").first.click()
    assert q("#auditCommand").inner_text() == "fdshell_ssh_metrics()"
    snap("audit")
    click('#auditCategories [data-scope="数据库"]')
    q("#auditDb").select_option("MySQL")
    assert "fdshell_sql_summary" in q("#activityTable").inner_text()
    assert q("#activityTable tbody tr").count() == 1
    click('#auditCategories [data-scope="全部"]')
    click("#activity")
    assert q("#tabs .tab.active").inner_text().count("连接与审计") == 1
    press("Control+f")
    assert q("#activitySearch").evaluate("(el)=>document.activeElement===el")
    q("#activitySearch").fill("fdshell_sql")
    assert "fdshell_sql_summary" in q("#activityTable").inner_text()
    q("#activitySearch").fill("")
    q("#auditResult").select_option("已拒绝")
    assert q("#activityTable tbody tr").count() == 1
    click("#sessions")
    assert q("#activityTable tbody tr").count() == 2
    q("#activityTable button").filter(has_text="Codex").click()
    assert q("#activityTable tbody tr").count() == 3
    click("#events")
    click("#tabs .tab.active .close")
    tab(3)
    click("#library")
    click("#newNote")
    q("#libDetail input").fill("PersonalTest")
    q("#libDetail textarea").fill("sample-canary-data")
    click("#libDetail .primary")
    assert not q("#noteTransfer").count()
    click("#libraryClose")
    click("#preferences")
    q("#prefSections button").nth(2).click()
    q(".storage-actions button").first.click()
    assert not q("#includeNotes").is_checked()
    click("#includeNotes")
    assert q("#noteCount").inner_text() == "1"
    assert q("#includeUi").is_checked()
    click("#includeConnections")
    assert q("#profileCount").inner_text() == "4"
    assert q("#backupRanges input[type=checkbox]").count() == 3
    snap("backup")
    q("#notePass").fill("test-passphrase-long")
    with p.expect_download() as down:
        click("#noteExport")
    file = down.value.path().read_bytes()
    assert b"sample-canary-data" not in file and file.startswith(b"FDSBACK2")
    click("#noteCancel")

    def load_file(data):
        q("#importFile").set_input_files(
            dict(
                name="data.fdsbackup", mimeType="application/octet-stream", buffer=data
            )
        )

    def restore(passphrase):
        q("#notePass").fill(passphrase)
        click("#noteImport")

    def rejected():
        p.wait_for_function("()=>$('noteStatus').textContent.includes('未导入')")
        assert not q("#noteCommit").is_visible()

    load_file(file[:-1] + bytes([file[-1] ^ 1]))
    restore("test-passphrase-long")
    rejected()
    click("#noteCancel")
    load_file(file)
    restore("wrong-phrase-long")
    rejected()
    restore("test-passphrase-long")
    q("#noteCommit").wait_for()
    assert q("#includeUi").is_checked() and q("#noteCount").inner_text() == "1"
    click("#noteCommit")
    click("#prefCancel")
    assert p.evaluate("notebook.length") == 1
    click("#preferences")
    load_file(file)
    restore("test-passphrase-long")
    click("#noteCommit")
    click("#prefSave")
    click("#library")
    # A module must not display an unrelated personal note after a restore.
    assert "PersonalTest" not in q("#libList").inner_text()
    click('#libKinds [data-lib="personal"]')
    assert "PersonalTest (2)" in q("#libList").inner_text()
    click('#libKinds [data-lib="builtin"]')
    click('#libScope [data-scope="达梦 DM8"]')
    assert q("#libList button").count() == 46
    assert q('#libScope [data-scope="达梦 DM8"] image').get_attribute("href").startswith("data:image/png")
    assert not errors, errors
    print(
        "PASS transfer interruption, retry + cancel, activity, encrypted notes export, wrong password, import with duplicates"
    )
    b.close()
