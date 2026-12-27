"""Use isolated sessions, synthetic input, and a memory-only export sink."""

from pathlib import Path
from playwright.sync_api import sync_playwright

root = Path(__file__).resolve().parents[2] / "docs"
errors = []
phrase = "synthetic-demo-only-long"

with sync_playwright() as api:
    b = api.chromium.launch(channel="msedge")

    def start():
        p = b.new_page(locale="zh-CN", viewport={"width": 1440, "height": 875})
        p.on("pageerror", lambda e: errors.append(str(e)))
        p.on(
            "console",
            lambda e: errors.append(e.text[:110]) if e.type == "error" else None,
        )
        p.set_default_timeout(5000)
        p.goto((root / "prototype.html").as_uri())
        return p

    p = start()

    def click(sel):
        p.locator(sel).click()

    def tab(i):
        p.evaluate("i=>switchTo(services[i])", i)

    def snap(name):
        p.mouse.move(0, 0)
        p.screenshot(animations="disabled", path=root / "preview" / (name + ".png"))

    def edit():
        p.keyboard.press("Control+Shift+e")
        assert p.locator("#protocol").is_hidden()
        assert not p.locator("#auditCommands").count()

    def save():
        click("#apply")
        p.locator("#options").wait_for(state="hidden")

    def show_menu(i, name):
        tab(i)
        p.locator(".leaf.current .fill").first.click(button="right")
        snap(name)

    tab(0)
    q = p.locator
    click("#add")
    assert q("#objectMenu button[id^=quick]:visible").evaluate_all("nodes => nodes.slice(-4).map(n=>n.id)") == ["quickSSH", "quickMySQL", "quickPg", "quickRedis"]
    snap("new-menu")
    click("#quickPg")
    assert q("#protocol").is_hidden() and q("#protocol").input_value() == "PostgreSQL"
    click("#cancel")
    for width in (960, 1280, 1440):
        p.set_viewport_size(dict(width=width, height=875))
        assert p.evaluate(
            """()=>{const centers=['library','add'].map(id=>{const r=document.querySelector('#'+id+' svg').getBoundingClientRect();return r.y+r.height/2});return Math.abs(centers[0]-centers[1])<0.5}"""
        )
    bg = "el=>getComputedStyle(el).backgroundColor"
    before = q("#tabs .tab.active").evaluate(bg)
    title = q("#tabs .tab.active button").first
    title.hover()
    assert (
        title.evaluate(bg) == "rgba(0, 0, 0, 0)"
        and q("#tabs .tab.active").evaluate(bg) == before
    )
    assert q("#objects summary.object-group svg").count() == 4
    q("#folders summary").first.click(button="right")
    assert q("#renameFolder").is_visible()
    p.keyboard.press("Escape")
    node = q(".leaf.current > .fill")
    node.click()
    assert q("#objects").is_hidden()
    node.click()
    assert q("#objects").is_visible()
    q("#objects summary.object-group").first.click()
    click("#activity")
    tab(0)
    assert q("#objects details details").first.evaluate("el=>!el.open")
    q("#objects summary.object-group").first.click()
    q("#objects button").first.click(button="right")
    snap("table-menu")
    p.keyboard.press("Escape")
    tab(1)
    expanded = q("#categories").bounding_box()["height"]
    click("#foldTools")
    assert (
        q("#activity").is_hidden()
        and q("#categories").bounding_box()["height"] > expanded
    )
    snap("rail-collapsed")
    q("#foldTools").press("Enter")
    assert q("#activity").is_visible()
    assert q("#objects [data-key-index]").count() == 6
    assert p.evaluate("""() => {
        const host = document.createElement("div");
        if (translations.get("下一批")?.[2] !== "Next batch" ||
            translations.get("回到首批")?.[3] !== "最初に戻る") return false;
        const fixture = {...current, item:0, items:Array.from({length:101}, (_,i)=>"x:"+i)};
        redisTree(fixture, host);
        const count = () => host.querySelectorAll("[data-key-index]").length;
        if (count() !== 50) return false;
        host.querySelector(".redis-batches button").click();
        if (count() !== 50 || !host.querySelector('[data-key-index="50"]')) return false;
        host.querySelector(".redis-batches button:last-child").click();
        if (count() !== 1) return false;
        host.querySelector(".redis-batches button").click();
        return host.querySelector("[data-key-index]").title === "x:0";
    }""")
    assert not q("#objects .key-modes,#redisList,#redisTree").count()
    click("#objects summary[title='shop:']")
    click("#objects summary[title='shop:cart:']")
    click("#objects [data-key-index='3']")
    assert q("#caption .key-name").text_content() == "shop:cart:items"
    click("#redisEdit")
    q("#stringValue").fill("sample update")
    assert q("#saveString").is_disabled()
    edit()
    click("#protect")
    save()
    snap("redis-edit")
    click("#saveString")
    assert p.evaluate("redisItem(current,3)[2] !== 'sample update'")
    click("#cancelStringReview")
    click("#saveString")
    q("#stringValue").fill("sample changed")
    assert not q("#confirmString").is_visible()
    q("#stringValue").fill("sample update")
    click("#saveString")
    click("#confirmString")
    click("#refreshRows")
    assert "sample update" in q("#result").inner_text()
    assert p.evaluate("redisItem(current,3)[1]===redisValues[3][1]")
    click("#redisEdit")
    q("#expiryMode").select_option("指定时长")
    q("#expiryTime").fill("0")
    assert q("#saveString").is_disabled()
    q("#expiryTime").fill("600")
    q("#expiryUnit").select_option("秒")
    click("#saveString")
    click("#confirmString")
    end = p.evaluate("deadline(current,3)")
    assert p.evaluate("secondsLeft(current,3)") in (599, 600)
    click("#redisEdit")
    q("#stringValue").fill("changed")
    click("#saveString")
    click("#confirmString")
    assert p.evaluate("deadline(current,3)") == end
    click("#ttlEdit")
    q("#expiryMode").select_option("永久")
    click("#saveExpiry")
    assert p.evaluate("secondsLeft(current,3)") == -1
    p.evaluate("selectItem(1)")
    click("#ttlEdit")
    q("#expiryMode").select_option("指定时长")
    q("#expiryTime").fill("2")
    q("#expiryUnit").select_option("小时")
    snap("redis-ttl")
    click("#saveExpiry")
    assert p.evaluate("secondsLeft(current,1)") in (7199, 7200)
    end = p.evaluate("deadline(current,1)")
    count = q("#tabs .tab").count()
    click("#records")
    q("#result .value-text").first.dblclick()
    q(".editing-cell input").fill("华东")
    snap("redis-inline")
    click("#saveLine")
    assert q("#result .value-text").first.inner_text() == "华东"
    assert q("#result .bytes").first.inner_text() == "6"
    assert p.evaluate("deadline(current,1)") == end
    assert q("#tabs .tab").count() == count
    q("#result .value-text").first.dblclick()
    q(".editing-cell input").fill("discard")
    q(".editing-cell input").press("Escape")
    assert q("#result .value-text").first.inner_text() == "华东"
    click("#undoLine")
    p.evaluate("selectItem(3)")
    snap("redis-tree")
    show_menu(1, "redis-menu")
    click("#openConsole")
    assert q("#redisCommand").evaluate("el=>el===document.activeElement")
    edit()
    assert "Redis" in q("#formTitle").inner_text()
    for width, height in ((1366, 768), (1280, 720), (1024, 640)):
        p.set_viewport_size(dict(width=width, height=height))
        assert q("#options").evaluate("el=>el.scrollHeight<=el.clientHeight+1"), (
            width,
            height,
            q("#options").evaluate("el=>[el.scrollHeight,el.clientHeight]"),
        )
    p.set_viewport_size(dict(width=1440, height=875))
    save()
    q("#redisCommand").fill("FLUSHALL")
    click("#redisRun")
    assert q("#riskDialog").is_visible()
    click("#riskCancel")
    assert q("#massWarning").is_visible()
    show_menu(3, "ssh-menu")
    click("#refreshProfile")
    assert q("#disconnectPrompt").is_visible()
    click("#keepSession")
    p.locator(".leaf.current .fill").first.click(button="right")
    click("#refreshProfile")
    click("#confirmDisconnect")
    assert q("#terminalInput").is_visible()
    p.locator(".leaf.current .fill").first.click(button="right")
    click("#serverState")
    edit()
    save()
    q("#terminalInput").fill("cd /home/dev")
    q("#terminalInput").press("Escape")
    q("#terminalInput").press("Enter")
    click("#activity")
    assert q("#auditDetail").is_hidden()
    assert p.evaluate("!mcpCalls.length && typeof auditLog === 'undefined'")
    assert p.evaluate("""() => {
        const event = {client:"Codex",tool:"fdshell_ssh_metrics",type:"SSH",result:"成功",
            args:"SYNTHETIC_CANARY",password:"SYNTHETIC_CANARY",path:"/home/dev"};
        return !previewMcpCall({...event, client:"SYNTHETIC_CANARY"})
            && !previewMcpCall({...event, tool:"SYNTHETIC_CANARY"})
            && !previewMcpCall({...event, result:"SYNTHETIC_CANARY"})
            && !previewMcpCall({...event, type:"MySQL"})
            && previewMcpCall(event);
    }""")
    q("#activityTable .audit-action").first.click()
    assert q("#auditCommand").inner_text() == "fdshell_ssh_metrics()"
    assert "SYNTHETIC_CANARY" not in q("#activityPanel").inner_text()
    snap("command-detail")
    click("#auditDetail button[aria-label=收起详情]")
    assert q("#auditCommand").count() == 0
    tab(3)
    for i in range(2):
        p.keyboard.press("Shift")
        p.keyboard.press("Shift")
        if i == 0:
            q("#libSearch").fill("lcp")
            assert "lscpu" in q("#libList").inner_text()
            q("#libSearch").press("Enter")
        else:
            assert "lscpu" in q("#libList button").first.inner_text()
            click("#libraryClose")
    tab(0)
    edit()
    q("#secret").fill("SYNTHETIC_CANARY_only")
    q("#remember").check()
    save()
    click("#refreshRows")
    click("#activity")
    assert p.evaluate("mcpCalls.length===1")
    p.evaluate("""previewMcpCall({client:"Agent",tool:"fdshell_sql_summary",
        type:"MySQL",result:"已拒绝",sql:"SYNTHETIC_CANARY"})""")
    p.wait_for_function("()=>!auditFrame")
    q("#activityTable .audit-action").first.click()
    assert q("#auditCommand").inner_text() == "fdshell_sql_summary()"
    assert not p.evaluate(
        "JSON.stringify([services,localStorage,mcpCalls]).includes('SYNTHETIC_CANARY')"
    )
    assert not p.evaluate("JSON.stringify(mcpCalls).includes('/home/dev')")
    p.evaluate("createQuery(services[0])")
    q("#draft").fill("DELETE FROM orders")
    assert q("#massWarning").is_visible()
    tab(0)
    p.evaluate(
        """for(let i=0;i<200;i++)notebook.push({scope:i%2?'SSH':'Redis',note:true,name:'synthetic'+i,code:'synthetic-demo-'+i,desc:''})"""
    )
    click("#preferences")
    assert "安全与存储" not in q("#prefSections").inner_text()
    q("#prefSections button").nth(2).click()
    assert "主密码" not in q("#prefRows").inner_text()

    def export(secrets):
        q(".storage-actions button").first.click()
        click("#includeConnections")
        click("#includeNotes")
        assert q("#noteCount").inner_text() == "200"
        assert q("#backupRanges input").count() == 3
        if secrets:
            q("#migration").select_option("credentials")
        q("#notePass").fill(phrase)
        with p.expect_download() as d:
            click("#noteExport")
        raw = d.value.path().read_bytes()
        assert raw.startswith(b"FDSBACK2") and all(
            v not in raw for v in (b"SYNTHETIC", b"orders.dev", b"synthetic-demo")
        )
        click("#noteCancel")
        return raw

    config = export(False)
    first = export(True)
    second = export(True)
    assert first[8:24] != second[8:24] and first[24:36] != second[24:36]
    for data, migrate in ((config, False), (first, True)):
        p = start()
        q = p.locator
        click("#preferences")
        q("#importFile").set_input_files(
            dict(
                name="test.fdsbackup", mimeType="application/octet-stream", buffer=data
            )
        )
        q("#notePass").fill(phrase)
        click("#noteImport")
        q("#noteCommit").wait_for()
        assert q("#migration").is_visible() == migrate
        if migrate:
            q("#migration").select_option("credentials")
        click("#noteCommit")
        click("#prefSave")
        assert p.evaluate(
            "notebook.length===200&&new Set(notebook.map(n=>n.code)).size===200 && !opened.length"
        )
        assert (
            p.evaluate(
                "async()=> (await readPassword(services.find(s=>s.label==='MySQL' && previewVault.has(s))))==='SYNTHETIC_CANARY_only'"
            )
            == migrate
        )
    print(
        "PASS menus, hover, folds, fixed type, command privacy, search, bulk notes, optional credential migration"
    )
    tab(0)
    click("#dataMenu")
    q("#objectMenu button").filter(has_text="Mock").click()
    n = q("#dataBody input").first
    p.evaluate("""window.showSaveFilePicker=async()=>({createWritable:async()=>({
 write:async x=>{window.parts.push(x);await new Promise(r=>setTimeout(r,5))},
 close:async()=>window.done=true,abort:async()=>window.aborted=true
 })})""")
    for fmt in ("JSON", "CSV"):
        n.fill("2501")
        p.evaluate("window.parts=[];window.done=false")
        q("#dataBody button").filter(has_text=fmt).click()
        p.wait_for_function("()=>window.done")
        assert p.evaluate("parts.length>=3")
        if fmt == "JSON":
            assert p.evaluate("JSON.parse(parts.join('')).at(-1).order_id==='202501'")
        else:
            assert p.evaluate(
                "parts.join('').split(String.fromCharCode(10)).length===2502"
            )
    n.fill("10000000")
    assert q("#dataBody tbody tr").count() == 1 and not q(".edit-records").is_visible()
    snap("mock")
    q("#dataBody button").first.click()
    q("#dataBody button").filter(has_text="取消").click()
    p.wait_for_function("()=>window.aborted")
    assert not errors, errors
    print(
        "PASS bounded Mock, multi-chunk CSV and JSON, 10M single-row preview + cancellation"
    )
    p = start()
    q = p.locator
    p.set_viewport_size(dict(width=1050, height=720))
    tab(0)
    p.evaluate("()=>{for(let n=0;n<9;n++)createQuery(services[0],null,true);}")
    tab(1)
    p.evaluate("()=>{for(let i=0;i<6;i++)selectItem(i)}")
    tab(3)
    assert q("#tabs").evaluate(
        "el=>el.scrollWidth>el.clientWidth && getComputedStyle(el).overflowX==='hidden'"
    )
    click("#tabList")
    q("#tabChoices button").first.wait_for(state="attached")
    assert q("#tabChoices").evaluate(
        "el=>el.scrollHeight>el.clientHeight && el.clientHeight===5*el.firstElementChild.offsetHeight"
    )
    assert q("#tabChoices button > svg:first-child").evaluate_all(
        "els=>els.map(e=>e.dataset.kind)"
    ) == q("#tabs .tab button:first-child > svg").evaluate_all(
        "els=>els.map(e=>e.dataset.kind)"
    )
    snap("tab-menu")
    q("#tabFilter").fill("catalog:latest")
    assert q("#tabChoices .choice").count() == 1
    assert q("#tabChoices").evaluate(
        "el=>el.scrollTop===0 && el.clientHeight===el.firstElementChild.offsetHeight"
    )
    assert q("#tabChoices .choice button").count() == 2
    q("#tabFilter").press("Enter")
    assert "catalog:latest" in q("#tabs .active").inner_text()
    assert q("#tabs").evaluate(
        "el=>{const t=el.querySelector('.active').getBoundingClientRect(),b=el.getBoundingClientRect();return t.x>=b.x-1 && t.right<=b.right+1}"
    )
    assert not errors, errors
    print("PASS overflow tabs, aligned list, search and keyboard switch")
    assert p.evaluate(
        "()=>['dotfiles','follow'].every(id=>!document.getElementById(id)?.querySelector('.tick'))"
    )
    base = p.evaluate("mcpCalls.length")
    p.evaluate("""()=>{for(let i=0;i<301;i++)previewMcpCall({
        client:"Codex",tool:"fdshell_status",type:"MCP",result:"成功"
    });}""")
    click("#activity")
    assert p.evaluate("mcpCalls.length") == base + 301
    assert q("#activityTable tr[data-event]").count() == 50
    for arrow in ["#auditNewer", "#auditOlder"]:
        assert q(arrow + " svg").count() == 1
        assert "undefined" not in q(arrow).inner_text()
    click("#auditOlder")
    first = q("#activityTable tr[data-event]").first.get_attribute("data-event")
    p.evaluate("""previewMcpCall({client:"Agent",tool:"fdshell_status",type:"MCP",result:"成功"})""")
    p.wait_for_function("()=>!auditFrame")
    assert q("#activityTable tr[data-event]").first.get_attribute("data-event") == first
    assert q("#auditDetail").is_hidden()
    assert q("#auditRange").inner_text() == f"52–101 / {base + 302}"
    assert q("#auditPager button svg").count() == 2
    snap("audit-pages")
    p.evaluate("previewGrants[0].set(services[0],{read:true})")
    q("#activityTable .audit-action").first.click()
    assert not q("#auditDetail small[title]").count()
    p.once("dialog", lambda d: d.dismiss())
    click("#deleteAudit")
    assert p.evaluate("mcpCalls.length") == base + 302
    p.once("dialog", lambda d: d.accept())
    click("#deleteAudit")
    assert p.evaluate("mcpCalls.length") == base + 301
    assert not p.evaluate("id=>mcpCalls.some(call=>call.id===Number(id))", first)
    assert q("#auditRange").inner_text() == f"52–101 / {base + 301}"
    assert q("#auditDetail").is_hidden()
    assert p.evaluate("previewGrants[0].get(services[0]).read")
    click("#auditNewer")
    q("#activitySearch").fill("不存在的数据")
    assert q("#auditPager").is_hidden()
    p.once("dialog", lambda d: d.dismiss())
    click("#clearAudit")
    assert p.evaluate("mcpCalls.length") == base + 301
    p.once("dialog", lambda d: d.accept())
    click("#clearAudit")
    assert p.evaluate("!mcpCalls.length && previewGrants[0].get(services[0]).read")
    assert q("#clearAudit").is_disabled() and q("#auditDetail").is_hidden()
    assert q("#activitySearch").input_value() == ""
    p.evaluate("previewGrants[0].delete(services[0])")
    assert not errors, errors
    print(
        "PASS full-session MCP retention, stable pages, private details, confirmed deletion and clear"
    )
    click("#preferences")
    q("#prefSections button").last.click()
    assert "服务未接入" in q("#agentSettings").inner_text()
    click("#agentSettings summary")
    assert q("#agentSettings li").count() == 3
    assert q("#agentSettings .pref-line").count() == 3 and q("#prefSave").is_hidden()
    assert "0 / 16" in q("#agentSettings").inner_text()
    assert "30 分钟" in q("#agentSettings").inner_text()
    assert "每次执行" not in q("#agentSettings").inner_text()
    snap("mcp")
    q("#prefSearch").fill("codex")
    assert q("#agentSettings").is_visible()
    click("#prefCancel")
    assert not errors, errors
    print("PASS agent setup guidance, search and unavailable state")
    p = start()
    q = p.locator
    tab(2)
    click("#dbNode span")
    assert q(".catalog tbody tr").count() == 3
    click("#dbNode span")
    assert q("#tabs .tab").count() == 2
    assert "行数 ≈" in q(".catalog").inner_text() and "表大小 ≈" in q(".catalog").inner_text()
    assert "1.0 M" in q(".catalog tbody").inner_text()
    snap("catalog")
    p.evaluate(
        """()=>{window.origTables=current.items;current.items=Array.from({length:205},(_,i)=>'grid'+String(i).padStart(3,'0'));document.querySelector('#catalogFilter').dispatchEvent(new Event('input'))}"""
    )
    assert q(".catalog tbody tr").count() == 100
    q("#catalogNext").click()
    assert "grid100" in q(".catalog tbody").inner_text()
    q("#catalogNext").click()
    assert q(".catalog tbody tr").count() == 5 and q("#catalogNext").is_disabled()
    q("#catalogPrev").click()
    q("#catalogFilter").fill("grid204")
    assert q(".catalog tbody tr").count() == 1 and not q("#catalogPager").is_visible()
    p.evaluate("()=>{current.items=window.origTables}")
    q("#catalogFilter").fill("metrics")
    q("#catalogFilter").press("Enter")
    q("#pageSize").select_option("10")
    click("#pageNext")
    assert (
        q("#result tbody tr").count() == 10 and q("#pageNumber").inner_text() == "2 / 3"
    )
    for size in ["25", "50", "100"]:
        q("#pageSize").select_option(size)
        assert q("#pageNumber").inner_text() == "1 / 1"
        assert q("#pagePrev").is_disabled() and q("#pageNext").is_disabled()
    q("#pageSize").select_option("10")
    click("#pageNext")
    click("#pageNext")
    assert q("#result tbody tr").count() == 4 and q("#pageNext").is_disabled()
    click("#pagePrev")
    assert q("#pageNumber").inner_text() == "2 / 3"
    q("#filterColumn").select_option("source")
    q("#resultFilter").fill("Web")
    assert q("#result tbody tr").count() == 8
    assert q("#pageNumber").inner_text() == "1 / 1"
    snap("filtered-results")
    assert q("#primary").is_hidden() and q("#divider").is_hidden()
    click("#queryFromTable")
    assert 'FROM "public"."metrics"' in q("#draft").input_value()
    assert q("#format").is_visible()
    click("#run")
    assert q("#result tbody tr").count() == 24
    snap("query-editor")
    q("#tabs .tab").nth(2).locator("button").first.click()
    click("#queryFromTable")
    assert q("#result tbody tr").count() == 24

    q("#draft").fill(
        'SELECT "source", "record_id" FROM "public"."metrics" ORDER BY "record_id" DESC LIMIT 3;'
    )
    click("#run")
    assert q("#result tbody tr").count() == 3
    assert (
        "source" in q("#result thead").inner_text()
        and "region" not in q("#result thead").inner_text()
    )
    for bad in (
        "SELECT * FROM public.metrics LIMIT 0",
        "SELECT missing FROM public.metrics LIMIT 1",
    ):
        q("#draft").fill(bad)
        click("#run")
        assert q("#stats").inner_text() == "未执行"
    q("#draft").fill("SELECT 7; SELECT 19;")
    q("#draft").evaluate("el=>el.setSelectionRange(0,8)")
    click("#run")
    assert q("#result tbody tr").count() == 1 and "19" not in q("#result").inner_text()
    q("#draft").press("Control+a")
    q("#draft").press("Control+Enter")
    assert q("#result tbody tr").count() == 2
    q("#draft").press("ArrowRight")
    click("#run")
    assert q("#result tbody tr").count() == 2
    p.evaluate("current.protect=false")
    for danger in [
        "DROP DATABASE demo",
        "DELETE FROM demo WHERE id=1",
        "DELETE FROM demo",
        "DROP TABLE demo",
    ]:
        q("#draft").fill("SELECT 1; " + danger)
        click("#run")
        assert q("#riskDialog").is_visible()
        snap("risk")
        click("#riskCancel")
        assert q("#draft").input_value().endswith(danger)
    q("#tabs .tab").nth(2).locator("button").first.click()
    assert (
        q("#resultFilter").input_value() == "Web" and q("#result tbody tr").count() == 8
    )
    click("#queryFromTable")
    assert q("#tabs .tab").count() == 4 and q("#draft").input_value().endswith(
        "DROP TABLE demo"
    )
    q("#draft").fill("SELECT 12345;")
    q("#draft").press("Control+s")
    p.wait_for_function("()=>!activeTab.saving && !queryChanged(activeTab)")
    q("#tabs .tab.active button").first.click(button="right")
    click("#anotherQuery")
    assert "public.metrics (2)" in q("#tabs .tab.active").inner_text()
    q("#draft").fill("SELECT 88;")
    click("#saveQuery")
    p.wait_for_function("()=>!activeTab.saving && !queryChanged(activeTab)")
    q("#objects button").first.click()
    click("#queryFromTable")
    assert "public.visits" in q("#tabs .tab.active").inner_text()
    p.keyboard.press("Control+Shift+q")
    assert q("#tabs .tab").count() == 6
    snap("query-tabs")
    assert "12345" not in p.evaluate("JSON.stringify([localStorage,mcpCalls])")
    p.reload()
    tab(2)
    p.wait_for_function(
        "()=>document.querySelectorAll('#objects [data-saved]').length===2"
    )
    p.evaluate(
        "()=>document.querySelector('#objects [data-saved]').closest('details').open=true"
    )
    q("#objects [data-saved]").first.click()
    assert q("#draft").input_value() == "SELECT 12345;"
    q("#tabs .tab.active .close").click()
    assert q("#objects [data-saved]").count() == 2
    assert not errors, errors
    print(
        "PASS database catalog, reusable tab, name search, result field filters and pages"
    )
    p.close()

    p = start()
    q = p.locator
    tab(0)

    def db_menu(action):
        q("#dbNode").click(button="right")
        click(action)

    def table_menu(action):
        q("#objects button").first.click(button="right")
        click(action)

    p.on("dialog", lambda d: d.accept())
    db_menu("#editDb")
    q("#dbEncoding").select_option("latin1")
    assert q("#objectApply").is_disabled()
    click("#objectCancel")
    p.evaluate("current.protect=false")
    db_menu("#editDb")
    q("#dbOption").select_option("utf8mb4_bin")
    assert "COLLATE utf8mb4_bin" in q("#objectSQL").inner_text()
    snap("db-properties")
    click("#objectApply")
    assert p.evaluate("current.dbDefaults.collation") == "utf8mb4_bin"
    table_menu("#renameTable")
    q("#nextName").fill("products")
    assert q("#objectApply").is_disabled()
    q("#nextName").fill("orders_archive")
    snap("rename-table")
    click("#objectApply")
    assert "orders_archive" in q("#tabs .tab.active").inner_text()
    table_menu("#reloadTable")
    assert q("#result tbody tr").count() == 24
    table_menu("#alterObject")
    for width in (1440, 840):
        p.set_viewport_size({"width": width, "height": 875})
        name = q("#tableName").bounding_box()
        add = q("#addField").bounding_box()
        assert (
            abs(name["y"] - add["y"]) < 1 and abs(name["height"] - add["height"]) < 1
        ), (name, add)
    p.set_viewport_size({"width": 1440, "height": 875})
    click("#tabs .tab.active .close")
    db_menu("#dbTransfer1")
    with p.expect_download() as downloaded:
        q("#matches button").first.click()
    import json

    record = json.loads(downloaded.value.path().read_text(encoding="utf8"))
    assert len(record["tables"]) == 3
    for segment in record["tables"]:
        segment["rows"] = segment["rows"][:1]
        segment["rows"][0][0] = "299999"

    def import_rows():
        db_menu("#dbTransfer0")
        with p.expect_file_chooser() as event:
            q("#matches button").first.click()
        event.value.set_files(
            {
                "name": "tables.json",
                "mimeType": "application/json",
                "buffer": json.dumps(record).encode(),
            }
        )

    import_rows()
    p.wait_for_function("()=>sqlModel(current,2).data.length===25")
    record["tables"][0]["rows"][0][0] = "300000"
    import_rows()
    p.wait_for_function(
        "()=>document.getElementById('noteText').textContent.includes('未导入任何')"
    )
    assert p.evaluate("sqlModel(current,0).data.length") == 25
    tab(2)
    p.evaluate("current.protect=false")
    db_menu("#editDb")
    assert q("#dbEncoding").is_editable() is False
    q("#dbOption").fill("15")
    assert "CONNECTION LIMIT 15" in q("#objectSQL").inner_text()
    click("#objectApply")
    q("#objects button").first.press("F2")
    q("#nextName").fill("sales_data")
    assert 'RENAME TO "sales_data"' in q("#objectSQL").inner_text()
    click("#objectApply")
    assert p.evaluate("current.items[0]") == "public.sales_data"
    tab(1)
    p.evaluate("current.protect=false")

    def key_menu(action):
        q("#objects [data-key-index='0']").click(button="right")
        click(action)

    key_menu("#renameKey")
    q("#nextName").fill("catalog:top")
    click("#objectApply")
    assert "catalog:top" == p.evaluate("current.items[0]")
    with p.expect_file_chooser() as event:
        key_menu("#importString")
    event.value.set_files(
        {"name": "demo.txt", "mimeType": "text/plain", "buffer": b"example"}
    )
    q("#stringValue").wait_for()
    click("#saveString")
    click("#confirmString")
    with p.expect_download() as exported:
        key_menu("#exportString")
    assert exported.value.path().read_text(encoding="utf8") == "example"
    p.evaluate(
        "()=>{stringValues.set(current,new Map([[0,['String','TTL','x'.repeat(8388608)]]]));workspace()}"
    )
    assert q("#result pre").text_content() == "x" * 4096
    assert q("#pagePrev").is_disabled() and not q("#pageNext").is_disabled()
    assert not q("#copyValue").count() and q("#copySegment").is_visible()
    q("#pageNext").click()
    assert q("#stats").text_content() == "4097–8192 B"
    q("#pagePrev").click()
    assert q("#stats").text_content() == "1–4096 B"
    p.evaluate(
        "()=>{stringValues.set(current,new Map([[0,['String','TTL','x'.repeat(4095)+'中文😀'+'y'.repeat(70000)]]]));workspace()}"
    )
    assert len(q("#result pre").text_content()) == 4095
    q("#pageNext").click()
    assert q("#result pre").text_content().startswith("中文😀")
    assert q("#result pre").evaluate("node => node.scrollWidth <= node.clientWidth + 1")
    p.evaluate("()=>{stringValues.set(current,new Map([[0,['String','TTL','x'.repeat(4095)+'中文😀\\n订单详情\\n编号 0021\\n地区 华东']]]));workspace()}")
    q("#pageNext").click()
    assert q("#pageNext").is_disabled() and not q("#pagePrev").is_disabled()
    if q("#hideNote").is_visible():
        click("#hideNote")
    snap("redis-segment")
    p.evaluate("()=>{window.firstKey=activeTab;selectItem(1);selectItem(0)}")
    assert p.evaluate("activeTab===window.firstKey")
    assert p.evaluate("opened.filter(t=>keyView(t)&&t.service===current&&t.item===0).length") == 1
    p.evaluate("()=>{for(let i=0;i<6;i++)selectItem(i);window.lastKey=activeTab;openTab(fresh(current,6))}")
    assert p.evaluate("activeTab===window.lastKey && opened.filter(t=>keyView(t)&&t.service===current).length===6")
    p.evaluate("()=>{selectItem(0);delete window.firstKey;delete window.lastKey}")
    p.evaluate(
        "()=>{stringValues.set(current,new Map([[0,['String','TTL','x'.repeat(8388608)]]]));workspace()}"
    )
    key_menu("#editString")
    assert q("#stringValue").count() == 0
    p.evaluate("()=>{current.hash=[['key','x'.repeat(8388608)]];selectItem(1)}")
    assert len(q("#result").inner_text()) < 1024 and p.evaluate("!activeTab.launchData")
    p.evaluate(
        "()=>{current.hash=Array.from({length:103},(_,i)=>['field-'+i,'000'+i]);workspace()}"
    )
    assert q("#result tbody tr").count() == 50
    q("#pageNext").click()
    assert (
        q("#result tbody tr").count() == 50 and "field-50" in q("#result").inner_text()
    )
    q("#pageNext").click()
    assert q("#pageNext").is_disabled() and q("#result tbody tr").count() == 3
    q("#resultFilter").fill("field-102")
    assert q("#result tbody tr").count() == 1
    q("#pagePrev").click()
    q("#resultFilter").fill("")
    assert q("#pagePrev").is_disabled() and q("#result tbody tr").count() == 50
    assert not errors, errors
    print(
        "PASS database properties, table rename, alignment, atomic transfer, Redis edit, 8 MiB limits"
    )
    b.close()
