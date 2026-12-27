"""Offline interaction checks using synthetic data and an isolated Edge profile."""

from pathlib import Path
import tomllib

from playwright.sync_api import sync_playwright

root = Path(__file__).resolve().parents[2] / "docs"
theme = tomllib.loads((root.parent / "design.toml").read_text(encoding="utf8"))
placeholder = bytes.fromhex(theme["color"]["placeholder"][0])
with sync_playwright() as api:
    b = api.chromium.launch(channel="msedge")
    p = b.new_page(locale="zh-CN", viewport={"width": 1366, "height": 830})
    p.set_default_timeout(2400)
    q = p.locator
    err = []
    p.on("pageerror", lambda e: err.append(str(e)))
    p.on(
        "request",
        lambda r: err.append(r.url[:80]) if r.url.startswith("http") else None,
    )
    p.on("console", lambda v: err.append(v.text[:160]) if v.type == "error" else None)

    def click(s):
        q(s).click()

    def tab(i):
        p.evaluate("i=>switchTo(services[i])", i)

    p.goto((root / "prototype.html").as_uri())
    for category, port in [("SSH", 22), ("Redis", 6379), ("数据库", None)]:
        p.evaluate("name=>showList(name)", category)
        for trigger in ["#createConnection", "#add"]:
            click(trigger)
            if port is None:
                assert q("#objectMenu button:visible").all_inner_texts() == [
                    "MySQL",
                    "PostgreSQL",
                ]
                click("#quickPg")
            assert q("#protocol").is_hidden()
            assert q("#protocol").input_value() == (category if port else "PostgreSQL")
            assert q("#port").input_value() == str(port or 5432)
            assert (
                q("#hostname").evaluate("e=>getComputedStyle(e,'::placeholder').color")
                == f"rgb{tuple(placeholder)}"
            )
            click("#cancel")
    p.evaluate("showList('全部')")
    click("#createConnection")
    click("#quickMySQL")
    assert q("#tls").is_checked() and q("#protect").is_checked()
    assert q("#revealSecret").is_disabled()
    click("#testConnection")
    assert "主机" in q("#formError").inner_text()
    for mode, port in [
        ("SSH", 22),
        ("Redis", 6379),
        ("MySQL", 3306),
        ("PostgreSQL", 5432),
    ]:
        click("#cancel")
        click("#createConnection")
        click("#quick" + ("Pg" if mode == "PostgreSQL" else mode))
        assert q("#protocol").input_value() == mode
        assert q("#db").is_hidden() == (mode == "SSH")
        assert q("#database").is_visible() == (mode == "Redis")
        assert q("#port").input_value() == str(port)
    assert q("#environment").input_value() == ""
    q("#environment").select_option("prod")
    env = q("#environment").bounding_box()
    assert abs(env["width"] - 144) < 1 and abs(env["y"] - q("#alias").bounding_box()["y"]) < 1
    q("#alias").fill("数据仓库")
    q("#hostname").fill("reports.dev.example")
    q("#account").fill("demo_viewer")
    assert q("#database").is_hidden()
    assert not q("#profileFolder").count()
    assert q("#remember").get_attribute("type") == "checkbox"
    assert abs(q("#account").bounding_box()["y"] - q("#secret").bounding_box()["y"]) < 2
    q("#account").blur()
    p.screenshot(animations="disabled", path=root / "preview/new.png")
    click("#testConnection")
    assert "未联网" in q("#connectionCheck").inner_text()
    assert p.evaluate("services.length===4 && $('options').open")
    assert p.evaluate("""() => {
        const [test, cancel, save] = ['testConnection','cancel','apply'].map(id=>$(id).getBoundingClientRect());
        return test.left < cancel.left && Math.abs(test.y - save.y) < 2 && Math.abs(save.y - cancel.y) < 2;
    }""")
    q("#secret").fill("example-placeholder")
    assert not q("#connectionCheck").inner_text()
    q("#secret").evaluate("el=>el.setSelectionRange(2,6)")
    click("#revealSecret")
    assert p.evaluate("""() => $('secret').type==='text' && document.activeElement===$('secret')
                          && $('secret').selectionStart===2 && $('secret').selectionEnd===6""")
    p.mouse.move(1, 1)
    assert q("#secret").get_attribute("type") == "text"
    click("#revealSecret")
    assert q("#secret").get_attribute("type") == "password"
    for trigger in ["Space", "Enter"]:
        q("#revealSecret").focus()
        p.keyboard.press(trigger)
        assert q("#secret").get_attribute("type") == "text"
        q("#account").focus()
        assert q("#secret").get_attribute("type") == "password"
    click("#testConnection")
    for width in [320, 385, 538, 640, 1280]:
        p.set_viewport_size({"width": width, "height": 620})
        assert p.evaluate("()=> $('options').scrollWidth<=$('options').clientWidth"), (
            width
        )
    q("#port").fill("65536")
    click("#testConnection")
    assert (
        "端口" in q("#formError").inner_text()
        and not q("#connectionCheck").inner_text()
    )
    click("#apply")
    assert q("#options").is_visible()
    q("#port").fill("80")
    q("#hostname").fill("bad@address")
    click("#apply")
    assert "主机" in q("#formError").inner_text()
    q("#hostname").fill("reports.dev.example")
    p.once("dialog", lambda d: d.dismiss())
    click("#tls")
    assert q("#tls").is_checked()
    p.once("dialog", lambda d: d.accept())
    click("#tls")
    assert not q("#tls").is_checked() and q("#hint").is_hidden()
    click("#apply")
    assert "明文" in q("#status").inner_text()
    assert (
        p.evaluate("connectionLink(current)") == "postgresql://reports.dev.example:80"
    )
    assert p.evaluate("current.protect && !current.tls && !current.database")
    assert p.evaluate("current.environment === 'prod' && goodProfile(profileFields(current))")
    assert q(".tab.active").get_attribute("data-env") == "prod"
    assert not p.evaluate(
        "JSON.stringify([services,localStorage]).includes('example-placeholder')"
    )
    p.keyboard.press("Control+Shift+e")
    assert q("#environment").input_value() == "prod"
    assert q("#revealSecret").is_disabled() and not q("#connectionCheck").inner_text()
    click("#testConnection")
    assert "未联网" in q("#connectionCheck").inner_text()
    click("#tls")
    assert not q("#connectionCheck").inner_text()
    assert (
        q("#secret").input_value() == ""
        and q("#account").input_value() == "demo_viewer"
    )
    q("#secret").fill("discard-me")
    p.keyboard.press("Escape")
    p.wait_for_function("()=>$('secret').value===''")
    p.reload()
    assert p.evaluate("services.length===4")
    assert "demo_viewer" not in p.evaluate("JSON.stringify(localStorage)")
    tab(0)
    assert p.evaluate(
        "async()=>{await document.fonts.ready;return Array.from(document.fonts).some(f=>f.family==='JetBrainsMono'&& f.status==='loaded')}"
    )
    sort = q("thead button").first
    for val in ["100759", "100782", "100782"]:
        sort.click()
        assert q("tbody tr").first.locator("td").nth(1).inner_text() == val
    q("#resultFilter").fill("待发货")
    assert q("tbody tr").count() == 8
    tab(1)
    p.locator("#objects summary[title='shop:']").click()
    p.locator('#objects [data-key-index="1"]').click()
    q("#resultFilter").fill("00014")
    assert q("tbody tr").count() == 1
    click("#json")
    assert '"store_id": "00014"' in q("#result").inner_text()
    tab(0)
    assert q("#resultFilter").input_value() == "待发货"
    tab(1)
    assert q("#json").get_attribute("aria-pressed") == "true"
    q("#resultFilter").fill("")
    click("#records")
    click("#theme")
    p.set_viewport_size({"width": 1366, "height": 830})
    click("#json")
    p.mouse.move(0, 0)
    p.screenshot(animations="disabled", path=root / "preview/redis-json.png")
    click("#records")
    for w in [320, 375, 570, 759, 760, 899, 900, 1100, 1366]:
        p.set_viewport_size({"width": w, "height": 550})
        assert p.evaluate(
            "()=>[...document.querySelectorAll('#work,.bar,.pane,#resultSearch')].every(n=>n.scrollWidth<=n.clientWidth+1)"
        ), w
        assert q("#caption").bounding_box()["width"] > 60
        assert q("#resultFilter").bounding_box()["width"] > 70
    assert not err, err
    print(
        "PASS create/edit form, port and target checks, reset on Escape, offline font, zero external requests, SQL local sort/filter, Redis leading zeros, per-tab state, narrow forms and compact view"
    )
    b.close()
