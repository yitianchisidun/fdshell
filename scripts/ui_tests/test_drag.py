"""Offline interaction checks using synthetic data and an isolated Edge profile."""

from pathlib import Path

from playwright.sync_api import sync_playwright

root = Path(__file__).resolve().parents[2]
with sync_playwright() as api:
    b = api.chromium.launch(channel="msedge")
    p = b.new_page(locale="zh-CN", viewport={"width": 1366, "height": 900})
    errors = []
    p.on("pageerror", lambda e: errors.append(str(e)))
    p.set_default_timeout(3200)
    p.add_init_script(
        "Object.defineProperty(navigator,'clipboard',{value:{writeText:async t=>{window.mockCopied=t}}});"
    )
    p.goto((root / "docs/prototype.html").as_uri())
    q = p.locator

    def click(sel):
        return q(sel).click()

    def folder(n):
        return q("#folders summary").filter(has_text=n)

    def src(sel, n):
        return q(sel + " .leaf > .fill").filter(has_text=n)

    def scope(n):
        q("#categories .scope").nth(n).click()

    def arrow(n):
        q("#categories .arrow").nth(n).click()

    def snap(n):
        p.screenshot(animations="disabled", path=root / "docs/preview" / (n + ".png"))

    arrow(0)
    click("#newFolder")
    q("#folderName").fill("测试环境")
    click("#folderForm .primary")
    scope(2)
    assert q("#branch-2 summary").count() == 2
    for row in q("#branch-2 summary").all():
        row.click()
    src("#branch-2", "订单中心").drag_to(folder("测试环境"))
    assert "订单中心" in q("#folders details").first.inner_text()
    assert (
        src("#branch-2", "订单中心").count() == 1
        and src("#folders", "订单中心").count() == 1
    )
    assert q("#groups .entry").count() == 2
    snap("folders")
    click("#undoMove")
    assert "订单中心" not in q("#folders details").first.inner_text()
    q("#groups .entry").first.drag_to(folder("测试环境"))
    assert "订单中心" in q("#folders details").first.inner_text()
    src("#folders", "订单中心").drag_to(folder("数据分析组"))
    assert "订单中心" not in q("#folders details").first.inner_text()
    assert "订单中心" in q("#folders details").nth(2).inner_text()
    src("#folders", "订单中心").drag_to(folder("数据分析组"))
    assert src("#folders", "订单中心").count() == 1
    click("#newFolder")
    q("#folderName").fill(" 测试环境 ")
    click("#folderForm .primary")
    assert "已存在" in q("#folderError").inner_text()
    click("#cancelNew")
    p.reload()
    assert not q("#folders").count()
    arrow(0)
    assert not q("#folders details[open]").count()
    folder("数据分析组").click()
    assert "订单中心" in q("#folders details").nth(2).inner_text()
    arrow(0)
    scope(3)
    assert q("#branch-3 .leaf").count() == 1
    src("#branch-3", "缓存服务").drag_to(q("#categories .scope").first)
    assert q("#picker").is_visible()
    q("#matches button").first.click()
    assert "缓存服务" in q("#folders details").first.inner_text()
    scope(1)
    src("#branch-1", "应用服务器").drag_to(folder("测试环境"))
    assert "应用服务器" in q("#folders details").first.inner_text()
    assert src("#branch-1", "应用服务器").count() == 1
    click("#hideNote")
    click("#groups .more")
    click("#showLink")
    assert q("#linkText").input_value() == "ssh://app.example:22"
    snap("link")
    click("#copyLink")
    assert p.evaluate("window.mockCopied") == "ssh://app.example:22"
    for index, expected in [
        (2, "mysql://orders.dev.example:3306"),
        (2, "postgresql://analytics.example:5432"),
        (3, "rediss://cache.dev.example:6379"),
    ]:
        scope(index)
        q("#groups .more").nth(int(expected.startswith("postgres"))).click()
        click("#showLink")
        assert q("#linkText").input_value() == expected
        click("#copyLink")
        assert p.evaluate("window.mockCopied") == expected
    assert (
        p.evaluate(
            "connectionLink({...services[0],endpoint:'user:sample@internal.example:3306/db?secret=test#fragment'})"
        )
        == "mysql://internal.example:3306"
    )
    assert (
        p.evaluate("connectionLink({...services[1],tls:false})")
        == "redis://cache.dev.example:6379"
    )
    p.evaluate(
        "() => {navigator.clipboard.writeText=async()=>{throw new Error('blocked')}}"
    )
    click("#branch-3 .more")
    click("#showLink")
    click("#copyLink")
    assert "Ctrl+C" in q("#linkStatus").inner_text()
    click("#dismissLink")
    scope(2)
    for row in q("#branch-2 > details").all():
        if not row.evaluate("el => el.open"):
            row.locator("summary").first.click()
    src("#branch-2", "订单中心").click()
    click("#add")
    click("#quickQuery")
    q("#draft").fill("SQL draft")
    src("#branch-2", "订单中心").drag_to(folder("电商平台"))
    assert q("#draft").input_value() == "SQL draft"
    assert q("#objects").count() == 1
    arrow(2)
    assert q("#draft").input_value() == "SQL draft"
    arrow(2)
    q("#branch-2 .more").first.click()
    click("#moveTo")
    q("#matches button").last.click()
    assert q("#draft").input_value() == "SQL draft"
    assert q("#tabs .tab").count() == 2
    assert not errors, errors
    print(
        "PASS cross-scope drag, list drag, root drop, undo, same folder, reload, menu move, draft protection, URL sanitization, mock clipboard and denied fallback"
    )
    b.close()
