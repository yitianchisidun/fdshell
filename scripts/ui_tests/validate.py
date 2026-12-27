"""Offline interaction checks using synthetic data and an isolated Edge profile."""

from pathlib import Path

from playwright.sync_api import sync_playwright

root = Path(__file__).resolve().parents[2]
shots = root / "docs" / "preview"
shots.mkdir(exist_ok=True)
with sync_playwright() as api:
    b = api.chromium.launch(channel="msedge")
    p = b.new_page(locale="zh-CN", viewport={"width": 1366, "height": 830})
    err = []
    p.on("pageerror", lambda e: err.append(str(e)))
    p.set_default_timeout(2500)
    p.goto((root / "docs/prototype.html").as_uri())

    def click(sel):
        p.locator(sel).click()

    def tab(i):
        p.evaluate("i => switchTo(services[i])", i)

    def snap(name):
        p.screenshot(animations="disabled", path=shots / (name + ".png"))

    def check_closed():
        assert p.locator('#categories .arrow[aria-expanded="false"]').count() == 5
        assert not p.locator("#folders").count()
        assert p.locator("#groups .entry").count() == 4

    check_closed()
    p.locator("#categories .arrow").first.click()
    assert not p.locator("#folders details[open]").count()
    p.locator("#folders summary").first.click()
    assert p.locator("#folders details[open]").count() == 1
    p.reload()
    check_closed()
    snap("all")
    assert p.locator("#groups .entry").count() == 4
    entry = p.locator("#groups .entry").first
    assert not entry.locator("small").count()
    assert entry.bounding_box()["height"] <= 46
    assert not entry.get_attribute("title")
    assert entry.locator("b").inner_text() == p.evaluate("services[0].name")
    assert entry.locator("b").evaluate("e => getComputedStyle(e).cursor") == "pointer"
    p.evaluate("services[0].fault = '离线测试，检查连接配置。'")
    entry.locator("b").click()
    assert p.locator("#failedConnection").is_visible()
    assert "离线测试" in p.inner_text("#failedReason")
    click("#failedConnection .primary")
    click("#restore")
    p.locator("#categories .scope").first.click()
    p.fill("#query", "订单")
    assert p.locator("#groups .entry").count() == 1
    p.keyboard.press("Enter")
    assert (
        "orders.dev" in p.evaluate("current.endpoint")
        and not p.locator("#settings").count()
    )
    p.locator("#categories .scope").nth(2).click()
    assert p.locator("#groups .entry").count() == 2
    snap("databases")
    p.fill("#query", "ANALYTICS")
    assert p.locator("#groups .entry").count() == 1
    p.fill("#query", "不存在")
    click("#groups button")
    assert p.locator("#groups .entry").count() == 2
    p.locator("#categories .scope").nth(4).click()
    assert "暂未接入" in p.inner_text("#groups")
    p.locator("#categories .scope").first.click()
    assert p.input_value("#query") == "订单"
    p.fill("#query", "")
    p.locator("#categories .arrow").nth(4).click()
    p.locator("#categories .arrow").nth(2).click()
    tab(0)
    click("#add")
    click("#quickQuery")
    p.fill("#draft", "SELECT 1")
    p.locator("#objects button").nth(1).click()
    assert p.locator("#tabs .tab").count() == 3
    p.locator("#tabs .tab").nth(1).locator("button").first.click()
    assert p.input_value("#draft") == "SELECT 1"
    p.locator("#tabs .tab").nth(2).locator(".close").click()
    p.locator("#objects button").first.click()
    assert p.locator(".target").count() == 0
    snap("mysql")
    click(".leaf.current .more")
    click("#editProfile")
    p.once("dialog", lambda d: d.accept())
    click("#tls")
    click("#protect")
    snap("options")
    click("#apply")
    assert "明文" in p.inner_text("#status") and not p.is_checked("#protect")
    assert p.locator("#simulation").count() == 0
    click("#hideNote")
    tab(2)
    p.keyboard.press("Control+Shift+e")
    assert p.is_checked("#tls") and p.is_checked("#protect")
    click("#cancel")
    p.locator("#objects button").nth(1).click()
    snap("postgres")
    tab(0)
    assert "明文" in p.inner_text("#status")
    p.keyboard.press("Control+k")
    assert not p.locator("dialog[open]").count()
    p.fill("#railFilter", "shuju")
    assert p.locator("#railMatches button").count() == 1
    snap("filter")
    p.keyboard.press("Enter")
    assert (
        "metrics" in p.inner_text("#tabs .active") and p.locator("#primary").is_hidden()
    )
    p.evaluate("fault('证书名称与目标不符。请检查地址和证书，未降级为明文。')")
    assert p.is_disabled("#refreshRows") and "证书" in p.inner_text("#warning")
    click("#restore")
    click("#refreshRows")
    assert "已更新" in p.inner_text("#status")
    tab(1)
    p.locator("#objects summary[title='shop:']").click()
    p.locator('#objects [data-key-index="1"]').click()
    snap("redis")
    tab(3)
    click("#theme")
    p.mouse.move(0, 0)
    snap("ssh")
    p.locator("#divider").press("ArrowRight")
    for width, height in [
        (1920, 1080),
        (1536, 864),
        (1280, 720),
        (1100, 650),
        (1099, 640),
        (900, 680),
        (899, 625),
        (768, 540),
        (640, 400),
        (480, 670),
        (375, 650),
        (320, 580),
    ]:
        p.set_viewport_size({"width": width, "height": height})
        p.evaluate("showList('全部')")
        assert p.locator("#overview").is_visible()
        assert p.evaluate(
            'document.querySelector("#overview").scrollWidth<=document.querySelector("#overview").clientWidth'
        )
        for i in (0, 1, 2, 3):
            tab(i)
            for key in ["ArrowUp", "ArrowDown"]:
                if i == 3 and p.locator("#divider").is_visible():
                    p.locator("#divider").press(key)
                else:
                    assert p.locator("#divider").is_hidden()
            out = p.evaluate(
                """() => [...document.querySelectorAll('html, body,main,header,.target,.bar,footer,#work,.pane')].filter(n=>n.scrollWidth>n.clientWidth+1).map(n=>[n.className,n.tagName,n.scrollWidth,n.clientWidth])"""
            )
            assert not out, (width, i, out)
        if width == 768:
            snap("compact")
    for zoom in [1, 1.25, 1.5, 1.75, 2]:
        p.set_viewport_size({"width": int(1600 / zoom), "height": int(1000 / zoom)})
        p.evaluate(
            "() => {current.endpoint='局域网测试 long-address.example '.repeat(25)}"
        )
        assert p.evaluate(
            '() => document.querySelector("main").scrollWidth<=document.querySelector("main").clientWidth'
        )
        p.keyboard.press("Control+Shift+e")
        assert p.evaluate(
            '() => document.querySelector("dialog").scrollWidth<=document.querySelector("dialog").clientWidth'
        )
        click("#cancel")
    p.set_viewport_size({"width": 1400, "height": 810})
    tab(0)
    click("#peekDDL")
    rect = p.locator("#divider").bounding_box()
    p.mouse.move(rect["x"] + 100, rect["y"] + 3)
    p.mouse.down()
    p.mouse.move(520, 310, steps=5)
    p.mouse.up()
    assert p.locator("#divider").get_attribute("aria-valuenow") != "40"
    # Only the idle SSH tab expires. The sibling targets the very same service.
    p.clock.install()
    p.evaluate("""() => {
        const s=services[3];
        prefs.idle="15";
        openTab(fresh(s, 0, 0, ++serial));
        window.idleTestFirst=activeTab;
        openTab(fresh(s, 0, 0, ++serial));
    }""")
    p.clock.fast_forward(600000)
    p.locator("#terminalInput").press("a")
    p.clock.fast_forward(301000)
    assert p.evaluate("idleTestFirst.idleClosed && !activeTab.idleClosed")
    p.clock.fast_forward(601000)
    assert p.locator("#sshClosed").is_visible()
    p.evaluate("reconnectTerminal()")
    assert p.locator("#terminalInput").is_enabled()
    assert not err, err
    print("48 layout, 5 logical zoom, separator and interaction checks passed")
    b.close()
