"""Offline interaction checks using synthetic data and an isolated Edge profile."""

import json
import sys
from pathlib import Path

from playwright.sync_api import sync_playwright

sys.stdout.reconfigure(encoding="utf8")
root = Path(__file__).resolve().parents[2] / "docs"
with sync_playwright() as api:
    b = api.chromium.launch(channel="msedge")
    p = b.new_page(locale="zh-CN", viewport={"width": 1536, "height": 936})
    errors = []
    p.on("pageerror", lambda e: errors.append(str(e)))
    p.on(
        "console", lambda e: errors.append(e.text[:160]) if e.type == "error" else None
    )
    p.set_default_timeout(2000)
    q = p.locator
    press = p.keyboard.press

    def click(selector):
        q(selector).click()

    def tab(i):
        p.evaluate("i=>switchTo(services[i])", i)

    def snap(name):
        p.mouse.move(0, 0)
        p.screenshot(animations="disabled", path=root / "preview" / (name + ".png"))

    def cmd(value):
        q("#terminalInput").fill(value)
        press("Escape")
        press("Enter")

    def shift():
        press("Shift")
        press("Shift")

    p.goto((root / "prototype.html").as_uri())
    assert not errors, errors
    tab(3)
    assert q(".ssh .bar:visible").count() == 0
    assert q("#monitor").is_hidden() and q("#remotePath").is_visible()
    assert q("#statusView").get_attribute("aria-pressed") == "false"
    assert p.evaluate("""() => {
        const box = selector => document.querySelector(selector).getBoundingClientRect();
        const center = r => r.top + r.height / 2;
        const a = box("#library svg"), b = box("#add svg");
        const title = box("#tabs .tab.active button:first-child");
        const close = box("#tabs .tab.active .close");
        return a.height === b.height && a.height > 0 &&
            Math.abs(center(a) - center(b)) < 0.5 &&
            close.left >= title.right && Math.abs(center(close) - center(title)) < 1;
    }""")
    p.evaluate("""() => {
        activeTab.showFileFilter = true;
        activeTab.fileTerm = "no_such_file__12345";
        displayFiles();
    }""")
    assert p.evaluate("""() => {
        const root = document.querySelector("#result");
        const r = root.querySelector(".empty");
        const text = new Range();
        text.selectNodeContents(r);
        const box = text.getBoundingClientRect();
        const pane = root.getBoundingClientRect();
        const top = root.querySelector("thead").getBoundingClientRect().bottom;
        return Math.abs(box.top + box.bottom - top - pane.bottom) < 4 &&
            Math.abs(box.left + box.right - pane.left - pane.right) < 4;
    }""")
    p.evaluate("""() => {
        activeTab.showFileFilter = false;
        activeTab.fileTerm = "";
        displayFiles();
    }""")
    p.evaluate("""() => {
        activeTab.remotePath = "/srv/app/removed";
        displayFiles();
    }""")
    missing = q("#result .empty.failure")
    assert "返回上级目录" in missing.inner_text()
    assert missing.evaluate("""el => {
        const label = new Range();
        label.selectNodeContents(el);
        const a = label.getBoundingClientRect(), b = el.getBoundingClientRect();
        const [red, green] = getComputedStyle(el).color.match(/[0-9]+/g).map(Number);
        return red > green && Math.abs(a.top + a.bottom - b.top - b.bottom) < 4;
    }""")
    click('#filesPane button[aria-label="上级目录"]')
    assert q("#remotePath").input_value() == "/srv/app"
    assert not missing.count() and q("#result tbody tr").count()
    assert q("#statusView").get_attribute("title") == "状态"
    click("#statusView")
    assert q("#monitor").is_visible()
    assert q("#statusView").get_attribute("title") == "状态"
    assert "1 s" in q("#monitor .monitor-heading").first.get_attribute("title")
    assert "SFTP · 60 s" in q("#mounts").inner_text()
    assert q("#mounts .metric").count() == 2
    assert "58 GiB" in q("#mounts tbody").inner_text()
    listing = q("#processes .process-list")
    assert listing.locator("tbody tr").count() > 8
    assert listing.evaluate("""list => {
        const height = list.querySelector('tbody tr').getBoundingClientRect().height;
        const header = list.querySelector('thead').getBoundingClientRect().height;
        const rows = (list.clientHeight - header) / height;
        return rows >= 6 && rows <= 8 && list.scrollHeight > list.clientHeight;
    }""")
    q("#processes button").filter(has_text="内存").first.click()
    assert "MiB" in listing.locator("thead").inner_text()
    assert "CPU" not in listing.locator("thead").inner_text()
    assert listing.locator("tbody tr").first.locator("td").first.inner_text() == "postgres"
    q("#processes button").filter(has_text="CPU").first.click()
    assert "CPU %" in listing.locator("thead").inner_text()
    assert "MiB" not in listing.locator("thead").inner_text()
    assert listing.locator("tbody tr").first.locator("td").first.inner_text() == "app"
    listing.evaluate("list => list.scrollIntoView({block:'center'})")
    snap("ssh-processes")
    listing.locator("button.stop-process").first.click()
    assert q(".stop-review").is_visible() and "PID" in q(".stop-review").inner_text()
    q(".stop-review button").first.click()
    q(".stop-review").wait_for(state="detached")
    assert listing.locator("tbody tr").count()>8
    q("#monitor").evaluate("pane => pane.scrollTop = 0")
    p.set_viewport_size({"width": 1190, "height": 780})
    p.wait_for_selector("#work.ssh.show-monitor:not(.parallel)")
    assert q("#remotePath").is_visible() and q("#follow").is_visible()
    assert q("#result").bounding_box()["height"] > 85
    assert q("#result").bounding_box()["y"] < q("#monitor").bounding_box()["y"]
    assert q("#monitor").bounding_box()["height"] > 140
    snap("ssh-status-stacked")
    p.set_viewport_size({"width": 1536, "height": 936})
    p.wait_for_selector("#work.ssh.parallel.show-monitor")
    assert q("#fileView").count() == 0
    p.evaluate("activeTab.monitorPending=true; monitorView(activeTab)")
    assert q("#monitor[aria-busy=true] .status-loading").inner_text()=="加载中…"
    assert "app.example" in q("#monitor .fact-grid").inner_text()
    p.evaluate("activeTab.monitorPending=false; monitorView(activeTab)")
    chart = q("#monitor .plot").first
    chart.hover(position={"x":2,"y":15})
    assert "18:57:00" in q(".plot-readout").first.inner_text()
    chart.hover(position={"x":chart.bounding_box()["width"]-2,"y":15})
    assert "18:58:00" in q(".plot-readout").first.inner_text()
    assert "128 KB/s" in q(".plot-readout").first.inner_text()
    q("#remotePath").click()
    assert q(".plot-readout").first.is_hidden()
    assert q("#pathHints button").all_inner_texts()[:2] == ["/srv/app", "/srv"]
    assert not q("#pathHints [aria-selected=true]").count()
    q("#remotePath").fill("con")
    press("ArrowUp")
    assert q("#pathHints [aria-selected=true]").inner_text() == "/srv/app/config"
    press("ArrowDown")
    press("Enter")
    assert q("#remotePath").input_value() == "/srv/app/config"
    assert q("#filePath [role=status]").count() == 0
    click("#recentPaths")
    assert q("#pathHints button").all_inner_texts()[:2] == ["/srv/app/config", "/srv/app"]
    press("Escape")
    q("#remotePath").fill("/srv/app")
    press("Enter")
    assert q("#remotePath").input_value() == "/srv/app"
    q("#remotePath").fill("config")
    press("Escape")
    assert q("#remotePath").input_value() == "/srv/app"
    p.evaluate("""() => {
        Object.defineProperty(navigator, "clipboard", {
          configurable:true,value:{writeText:async t=>{window.ttyCopied=t}}
        });
        const log=document.querySelector("#consoleLog");
        const walker=document.createTreeWalker(log,NodeFilter.SHOW_TEXT);
        while(walker.nextNode()){
          const t=walker.currentNode, i=t.data.indexOf("Ubuntu");
          if(i>=0){getSelection().setBaseAndExtent(t,i,t,i+6);break}
        }
    }""")
    press("Control+Shift+c")
    assert p.evaluate("window.ttyCopied") == "Ubuntu"
    snap("terminal-selection")
    terminal_top = q("#primary").bounding_box()["y"]
    press("Control+f")
    assert q("#needle").input_value() == "Ubuntu"
    assert q("#primary").bounding_box()["y"] == terminal_top
    assert q("#localFind").bounding_box()["width"] <= 366
    q("#needle").fill("US")
    assert q("#nextHit").is_enabled()
    press("Enter")
    press("Shift+Enter")
    assert p.evaluate("CSS.highlights.get('current-match')?.size") == 1
    assert p.evaluate("CSS.highlights.get('match')?.size") > 0
    assert not q("#resumeTerminal").count()
    snap("terminal-find")
    q("#terminalInput").fill("pwd")
    assert q("#terminalInput").input_value() == "pwd" and q("#localFind").is_visible()
    q("#terminalInput").fill("")
    q("#needle").focus()
    press("Escape")
    assert q("#localFind").is_hidden()
    press("Control+f")
    press("Escape")
    assert q("#localFind").is_hidden()
    assert q("#consoleLog a").first.get_attribute("href")=="https://help.ubuntu.com/"
    p.evaluate("navigator.clipboard.readText=async()=> 'pwd'")
    q("#consoleLog").click(button="right")
    click("#pasteTerminal")
    assert q("#terminalInput").input_value()=="pwd"
    q("#terminalInput").fill("")
    p.evaluate("delete navigator.clipboard;getSelection().removeAllRanges()")
    assert q("#dotfiles svg[data-kind=eye]").is_visible()
    assert q("#follow svg[data-kind=follow]").is_visible()
    click("#statusView")
    assert q("#monitor").is_hidden() and q("#remotePath").is_visible()
    assert q("#statusView svg[data-kind=outlinePulse]").is_visible()
    click("#statusView")
    assert (
        q("#monitor").is_visible()
        and q("#statusView svg[data-kind=pulse]").is_visible()
    )
    assert q("#folders .latency").count() == 4
    q("#result").click(position={"x": 30, "y": 440}, button="right")
    assert q("#newFileHere").is_visible() and q("#removeEntry").count() == 0
    click("#newFileHere")
    for invalid in ["../escape", "x" * 256, "def\u202etxt"]:
        q("#fileInput").fill(invalid)
        click("#fileForm .primary")
        assert q("#fileDialog").is_visible()
    q("#fileInput").fill("demo.txt")
    click("#fileForm .primary")
    demo = q("#result .file-name").filter(has_text="demo.txt")
    demo.click(button="right")
    snap("sftp-menu")
    with p.expect_popup() as preview:
        click("#previewFile")
    viewer = preview.value
    assert viewer.locator("#fileText").evaluate("e => e.readOnly")
    assert viewer.locator("#saveFileText").is_hidden()
    viewer.close()
    demo.click(button="right")
    with p.expect_popup() as popup:
        click("#openFile")
    editor = popup.value
    assert editor.title() == "app.example:22 · /srv/app/demo.txt"
    assert not editor.locator("#saveFileText,#closeEditor").count()
    assert editor.locator(".file-window header").is_hidden()
    assert editor.locator(".file-window footer").is_hidden()
    editor.locator("#fileText").fill("demo")
    editor.locator("#fileText").press("Control+s")
    assert "已保存" in editor.locator(".save-note").inner_text()
    assert editor.locator(".file-window footer").is_hidden()
    editor.locator("#fileText").fill("")
    editor.once("dialog", lambda d: d.dismiss())
    editor.locator("#fileText").press("Control+s")
    assert editor.locator("header strong[data-dirty]").is_visible()
    assert editor.locator(".file-window footer").is_hidden()
    editor.locator("#fileText").fill("unsaved draft")
    p.evaluate("""() => {
        const files = current.files.get('/srv/app');
        window.removedDemo = files.splice(files.findIndex(item => item[0] === 'demo.txt'),1)[0];
    }""")
    editor.locator("#fileText").press("Control+s")
    assert "远端文件不存在" in editor.locator(".save-note").inner_text()
    assert editor.locator("#fileText").input_value() == "unsaved draft"
    assert editor.locator(".file-window footer").is_hidden()
    p.evaluate("""() => current.files.get('/srv/app').push(window.removedDemo)""")
    editor.locator("#fileText").fill("demo")
    editor.close()
    with p.expect_popup() as popup:
        p.evaluate(r"""() => openFileText('/srv/app', ['sample.bin', '70 KB', 'x'.repeat(70000)+'\u0000y'])""")
    unsupported = popup.value
    assert unsupported.locator("#fileText").is_hidden()
    assert unsupported.locator("#pageForward").is_hidden()
    assert unsupported.locator("#pageBack").is_hidden()
    assert unsupported.locator(".unsupported").inner_text() == "当前文件不支持预览"
    unsupported.close()
    with p.expect_popup() as popup:
        q("#result .file-name").filter(has_text="README.md").dblclick()
    editor = popup.value
    editor.locator("pre .section").first.wait_for(timeout=4000)
    editor.screenshot(animations="disabled", path=root / "preview/file-editor.png")
    assert editor.locator("#saveFileText").is_hidden()
    editor.close()
    p.evaluate(
        """()=>{entries('/srv/app').push(['large.log','8 MiB','a'.repeat(16383)+'🌏'+'b'.repeat(8388608)]);displayFiles()}"""
    )
    with p.expect_popup() as popup:
        q("#result .file-name").filter(has_text="large.log").dblclick()
    editor = popup.value
    assert (
        editor.locator("#fileText").input_value() == "a" * 16383 + "🌏"
        and editor.locator("#saveFileText").is_hidden()
    )
    editor.locator("#pageForward").click()
    assert editor.locator("#fileText").input_value() == "b" * 16383
    editor.locator("#pageBack").click()
    assert editor.locator("#fileText").input_value().endswith("🌏")
    editor.close()
    p.evaluate("""()=>{entries('/srv/app').pop();displayFiles()}""")
    demo.click(button="right")
    with p.expect_download() as download:
        click("#saveExample")
    assert download.value.suggested_filename.startswith("fdshell-")
    assert p.evaluate("jobs.at(-1).download")
    download.value.delete()
    demo.click(button="right")
    click("#fileAccess")
    assert q("#modeNumber").input_value() == "600"
    q("#modeNumber").fill("888")
    assert q("#entrySave").is_disabled()
    q("#modeNumber").fill("640")
    assert "-rw-r-----" in q("#entryFields output").inner_text()
    snap("permissions")
    click("#entrySave")
    demo.click(button="right")
    click("#compressEntry")
    q("#archiveType").select_option(".7z")
    assert q("#entrySave").is_disabled() and "7z" in q("#entryError").inner_text()
    snap("missing-tool")
    q("#archiveType").select_option(".zip")
    click("#entrySave")
    q("#result .file-name").filter(has_text="demo.txt.zip").click(button="right")
    click("#extractEntry")
    click("#entrySave")
    assert p.evaluate("entries('/srv/app/demo.txt-解压')[0][2]==='demo'")
    p.evaluate(
        "entries('/srv/app').splice(-2);current.files.delete('/srv/app/demo.txt-解压');displayFiles()"
    )
    demo.press("Shift+F10")
    click("#removeEntry")
    click("#abortDelete")
    demo.click(button="right")
    click("#removeEntry")
    click("#commitDelete")
    assert not demo.count()
    q("#result .file-name").filter(has_text="assets").click(button="right")
    assert q("#openFolder").is_visible()
    press("Escape")
    assert q("#objects").count() == 0
    assert q("#remotePath").input_value() == "/srv/app"
    for div in ["#railDivider", "#divider"]:
        x = q(div).bounding_box()
        left = q("#rail").bounding_box()["width"]
        right = q("#filesPane").bounding_box()["width"]
        p.mouse.move(x["x"] + 3, x["y"] + 200)
        p.mouse.down()
        p.mouse.move(x["x"] + 34, x["y"] + 200, steps=4)
        p.mouse.up()
        assert q("#rail" if div == "#railDivider" else "#filesPane").bounding_box()[
            "width"
        ] != (left if div == "#railDivider" else right)
        if div == "#divider":
            resized = q("#filesPane").bounding_box()["width"]
            p.evaluate("displayFiles()")
            assert abs(q("#filesPane").bounding_box()["width"] - resized) < 1
        q(div).dblclick()
    assert ".gitignore" in q("#result").inner_text()
    p.evaluate("""() => {
        const path = $("remotePath").value;
        window.savedEntries = entries(path);
        current.files.set(path, Array.from({length: 1001}, (_, i) => ["file-" + i + ".txt", "1 KB"]));
        displayFiles();
    }""")
    assert q("#result tbody tr").count() == 200
    click("#directoryNext")
    assert q("#directoryNumber").inner_text() == "2"
    q("#directoryFilter").fill("FILE-215")
    assert (
        q("#result tbody tr").count() == 1
        and "file-215.txt" in q("#result").inner_text()
    )
    for _ in range(4):
        click("#directoryNext")
    assert q("#directoryNext").is_disabled() and q("#result tbody tr").count() == 1
    for _ in range(3):
        click("#directoryPrev")
    assert q("#directoryNumber").inner_text() == "3"
    click("#directoryPrev")
    assert q("#directoryNumber").inner_text() == "1"
    p.evaluate("""() => {
        current.files.set($("remotePath").value, window.savedEntries);
        delete window.savedEntries;
        displayFiles();
    }""")
    assert q("#directoryPager").count() == 0
    click("#dotfiles")
    assert ".gitignore" not in q("#result").inner_text()
    click("#dotfiles")
    assert q("#result .fileSort").count() == 2
    for direction in ["ascending", "descending"]:
        q("#result .fileSort").nth(1).click()
        assert q("#result th").nth(1).get_attribute("aria-sort") == direction
        names = q("#result .file-name .clip").all_text_contents()
        assert names[-2:] == ([".gitignore","README.md"] if direction == "ascending" else ["README.md",".gitignore"]), names
    assert not q("#result .fileSort[title]").count()
    q("#result .fileSort").nth(1).click()
    assert q("#result th").nth(1).get_attribute("aria-sort")=="none"
    assert q("#result th").first.get_attribute("aria-sort")=="ascending"
    q("#result .file-name").filter(has_text="assets").dblclick()
    assert q("#remotePath").input_value() == "/srv/app/assets"
    cmd("cd /var/log")
    assert q("#remotePath").input_value() == "/var/log"
    assert q("#follow").get_attribute("aria-pressed") == "true"
    assert q("#follow svg").evaluate(
        """e => getComputedStyle(e).backgroundColor === 'rgba(0, 0, 0, 0)'
        && getComputedStyle(e).color === getComputedStyle(e.parentElement).color"""
    )
    follow_shape = q("#follow svg path").get_attribute("d")
    glyphs = dict(line.split(" ", 1) for line in
                  (root.parent / "crates/app/assets/symbols.txt").read_text(encoding="utf8").splitlines())
    assert follow_shape == glyphs["follow"]
    click("#follow")
    assert q("#follow").get_attribute("aria-pressed") == "false"
    assert q("#follow svg[data-kind=followPaused]").is_visible()
    paused = q("#follow svg path").get_attribute("d")
    assert paused != follow_shape and paused == glyphs["pause-folder"]
    assert "已暂停" in q("#follow").get_attribute("title")
    cmd("cd /srv/app")
    assert q("#remotePath").input_value() == "/var/log"
    click("#follow")
    assert q("#follow svg path").get_attribute("d") == follow_shape
    assert q("#remotePath").input_value() == "/srv/app"
    assert p.evaluate("""() => {
        const term = $("consoleLog"), other = $("remotePath");
        const size = el => parseFloat(getComputedStyle(el).fontSize);
        const before = size(term), side = size(other);
        const wheel = (deltaY, ctrlKey) => term.dispatchEvent(new WheelEvent("wheel", {
            deltaY, ctrlKey, bubbles: true, cancelable: true
        }));
        if (!wheel(-100, false) || size(term) !== before) return false;
        if (wheel(-100, true) || size(term) !== before + 1 || size(other) !== side) return false;
        if (size($("terminalInput")) !== before + 1) return false;
        return !wheel(100, true) && size(term) === before;
    }""")
    q("#terminalInput").fill("touc")
    touch = q("#completions .completion-name").first
    assert touch.inner_text() == "touch" and touch.evaluate("e => e.scrollWidth <= e.clientWidth")
    assert not q("#completions [aria-selected=true]").count()
    press("Tab")
    assert q("#terminalInput").input_value() == "touch"
    q("#terminalInput").fill("sudo ")
    assert "sudo -i" in q("#completions button").first.inner_text()
    assert not q("#completions [aria-selected=true]").count()
    press("ArrowDown")
    press("Enter")
    assert q("#terminalInput").input_value() == "sudo -i"
    q("#terminalInput").fill("ls")
    assert q("#completions").is_visible()
    snap("completion")
    assert not q("#completions [aria-selected=true]").count()
    press("ArrowUp")
    assert q("#completions button").last.get_attribute("aria-selected") == "true"
    press("ArrowDown")
    assert q("#completions button").first.get_attribute("aria-selected") == "true"
    press("ArrowUp")
    assert q("#completions button").last.get_attribute("aria-selected") == "true"
    q("#terminalInput").fill("cd /")
    assert not q("#completions [aria-selected=true]").count()
    press("Enter")
    assert q("#remotePath").input_value() == "/"
    cmd("cd /srv/app")
    q("#terminalInput").fill("ls")
    press("ArrowDown")
    press("ArrowDown")
    press("Enter")
    assert q("#terminalInput").input_value() == "ls -a"
    press("Enter")
    cmd("ls")
    press("ArrowUp")
    assert q("#terminalInput").input_value() == "ls" and q("#completions").is_hidden()
    press("ArrowUp")
    assert q("#terminalInput").input_value() == "ls -a" and q("#completions").is_hidden()
    press("ArrowDown")
    assert q("#terminalInput").input_value() == "ls" and q("#completions").is_hidden()
    press("Space")
    assert q("#completions").is_visible()
    q("#terminalInput").fill("lsc")
    press("Tab")
    assert q("#terminalInput").input_value() == "lscpu"
    cmd("clear")
    assert "Last login" not in q("#consoleLog").inner_text()
    q("#primary").click(button="right")
    snap("terminal-menu")
    click("#streamToggle")
    p.wait_for_function(
        "()=>document.querySelector('#consoleLog').textContent.includes('INFO')",
        timeout=3500,
    )
    q("#terminalInput").fill("unfinished")
    q("#primary").click(button="right")
    click("#clearScreen")
    assert "INFO" not in q("#consoleLog").inner_text()
    p.wait_for_function(
        "()=>document.querySelector('#consoleLog').textContent.includes('INFO')",
        timeout=3500,
    )
    assert q("#terminalInput").input_value() == "unfinished"
    q("#primary").click(button="right")
    click("#streamToggle")
    press("Control+f")
    q("#needle").fill("INFO")
    assert "1 / " in q("#hits").inner_text()
    press("Escape")
    assert q("#terminalInput").input_value() == "unfinished"
    print(
        "PASS SSH layout, context menu, cd follow, dotfiles, clear while streaming, hints"
    )
    shift()
    assert q("#libraryPanel").is_visible()
    click("#newNote")
    q("#libDetail input").fill("草稿")
    q("#libDetail textarea").fill("pwd")
    click("#libDetail .primary")
    q("#libSearch").fill("草稿")
    assert q("#libList button").count() == 1
    click("#libraryClose")
    click("#preferences")
    snap("preferences")
    switch = q("#pref-glass")
    bounds = switch.bounding_box()
    assert bounds and not switch.is_checked()
    sx, sy = bounds["x"], bounds["y"] + bounds["height"] / 2
    for start, end, dy, expected in [
        (9, 61, 0, True), (24, -15, 0, False), (9, 31, 57, False)
    ]:
        p.mouse.move(sx + start, sy)
        p.mouse.down()
        p.mouse.move(sx + end, sy + dy, steps=5)
        p.mouse.up()
        assert switch.is_checked() == expected
        assert p.locator("html.noGlass").count() == int(not expected)
    for expected in (True, False):
        switch.click()
        assert switch.is_checked() == expected
    print("PASS glass switch drag, overshoot, cancellation and click")
    assert q(".pref-foot button:visible").evaluate_all("""buttons => {
        const boxes = buttons.map(b=>b.getBoundingClientRect())
        return boxes.length===3 && boxes.every(b=>Math.abs(b.top-boxes[0].top)<1 && Math.abs(b.bottom-boxes[0].bottom)<1)
    }""")
    q("#prefSections button").nth(1).click()
    snap("shortcuts")
    for query in ["", "Ctrl", ""]:
        q("#prefSearch").fill(query)
        headings = q("#prefRows .pref-group").all_text_contents()
        assert len(headings) >= 2 and len(headings) == len(set(headings))
    for item in q("#railTools button").all():
        assert item.evaluate("""el => {
            const a=el.getBoundingClientRect(), b=el.querySelector("svg").getBoundingClientRect();
            return Math.abs(a.top+a.height/2-b.top-b.height/2)<1
        }""")
    click("#shortcut-find")
    press("Control+k")
    assert "冲突" in q("#prefNotice").inner_text()
    press("Escape")
    click("#shortcut-find")
    press("Control+Shift+L")
    q("#prefSections button").nth(2).click()
    q(".storage-actions button").first.click()
    q("#notePass").fill("synthetic-user-pass-example")
    with p.expect_download() as d:
        click("#noteExport")
    encrypted = d.value.path().read_bytes()
    assert encrypted.startswith(b"FDSBACK2")
    click("#noteCancel")
    data = p.evaluate(
        "()=>({format:'fdshell.ui.v1', settings:structuredClone(draftPrefs)})"
    )
    assert "unfinished" not in str(data) and "endpoint" not in str(data)

    def imp(obj):
        q("#importFile").set_input_files(
            dict(
                name="config.json",
                mimeType="application/json",
                buffer=json.dumps(obj).encode(),
            )
        )

    imp({**data, "password": "deny"})
    p.wait_for_function(
        "()=>document.querySelector('#prefNotice').textContent.includes('未应用')"
    )
    imp(data)
    p.wait_for_function(
        "()=>document.querySelector('#prefRows').textContent.includes('导入预览')"
    )
    click("#prefSave")
    press("Control+Shift+L")
    assert q("#needle").is_visible()
    press("Escape")
    click("#preferences")
    q("#prefSections button").nth(0).click()
    q("#pref-language").select_option("ja")
    click("#prefSave")
    assert (
        p.locator("html").get_attribute("lang") == "ja"
        and q("#terminalInput").input_value() == "unfinished"
    )
    click("#preferences")
    q("#pref-language").select_option("system")
    click("#prefSave")
    assert q("#preferences").inner_text() == "应用设置"
    print("PASS notes, language, key collision and import allowlist")
    tab(0)
    click("#add")
    click("#quickQuery")
    q("#draft").fill("select order_id,total from orders where total > 100")
    click("#format")
    assert "SELECT" in q("#draft").input_value(), (q("#draft").input_value(), errors)
    click("#undoFormat")
    assert q("#draft").input_value().startswith("select")
    q("#draft").fill("SEL")
    assert q("#completions").is_visible()
    press("Enter")
    assert q("#draft").input_value() == "SEL\n"
    q("#draft").fill("SEL")
    press("ArrowDown")
    press("Enter")
    assert q("#draft").input_value() == "SELECT "
    shift()
    snap("library")
    shift()
    assert q("#libraryPanel").is_hidden()
    shift()
    assert q("#libraryPanel").is_visible()
    click("#libScope [data-scope=Docker]")
    q("#libSearch").fill("docker ps")
    assert "docker ps" in q("#libDetail pre").first.inner_text()
    assert q("#libDetail .help-option code").first.inner_text() == "-a"
    assert q("#copyUsage").is_visible()
    snap("docker-reference")
    for module, term, result in [
        ("Docker", "容器 已停止", "docker ps"),
        ("SSH", "根目录 运行", "chroot"),
        ("SSH", "ls 隐藏", "ls"),
        ("PostgreSQL", "重命名用户组", "ALTER GROUP"),
        ("Redis", "剩余有效期", "TTL"),
    ]:
        click(f"#libScope [data-scope='{module}']")
        q("#libSearch").fill(term)
        assert result in q("#libList").inner_text(), (term, result)
    click("#libraryClose")
    tab(1)
    p.locator("#objects summary[title='shop:']").click()
    p.locator('#objects [data-key-index="1"]').click()
    assert q("#toggleConsole").count() == 0
    p.locator(".leaf.current .fill").first.click(button="right")
    click("#openConsole")
    q("#redisCommand").fill("HG")
    assert not q("#completions [aria-selected=true]").count()
    press("ArrowDown")
    press("Enter")
    assert q("#redisCommand").input_value() == "HGET "
    q("#redisCommand").fill("HGET shop:region store_id")
    press("Enter")
    assert "00014" in q("#redisOutput").inner_text()
    q("#redisCommand").fill("GET catalog:featured")
    press("Enter")
    assert "desk" in q("#redisOutput").inner_text()
    assert "00014" in q("#redisOutput").inner_text()
    snap("redis-console")
    press("ArrowUp")
    assert q("#redisCommand").input_value() == "GET catalog:featured"
    for line, reply in [
        ("GETRANGE catalog:featured 2 5", "desk"),
        ("HSTRLEN shop:region store_id", "5"),
        ("EXISTS shop:region", "1"),
        ("HEXISTS shop:region store_id", "1"),
        ("PTTL missing", "-2"),
        ("SCARD missing", "0"),
        ("GETRANGE catalog:featured 0 4096", "检查命令和键类型"),
    ]:
        q("#redisCommand").fill(line)
        press("Enter")
        assert q("#redisOutput pre").last.inner_text() == reply
    p.locator(".tab.active .close").click()
    assert q("#disconnectPrompt").is_visible() and q("#keepSession:focus").count()
    press("Escape")
    assert q("#redisConsole").is_visible()
    p.locator(".tab.active .close").click()
    q("#keepSession").click()
    assert q("#redisConsole").is_visible()
    p.locator(".tab.active .close").click()
    q("#confirmDisconnect").click()
    assert q("#redisConsole").is_hidden()
    assert q("#keyCopy").is_visible()
    assert not errors, errors
    print("PASS SQL formatter + undo, SQL + redis hints, hash sample")
    b.close()
