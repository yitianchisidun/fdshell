"""Check actual computed styles, including user and OS motion preferences."""
from pathlib import Path
import tomllib

from playwright.sync_api import sync_playwright

root = Path(__file__).resolve().parents[2]
values = tomllib.loads((root / "design.toml").read_text(encoding="utf8"))


def rgb(name, dark):
    return f"rgb{tuple(bytes.fromhex(values['color'][name][dark]))}"


with sync_playwright() as api:
    browser = api.chromium.launch(channel="msedge")
    page = browser.new_page(locale="zh-CN", reduced_motion="no-preference")
    page.goto((root / "docs/prototype.html").as_uri())
    for dark in (False, True):
        page.evaluate("""dark => {
          document.documentElement.classList.toggle("dark", dark);
          document.documentElement.classList.add("noMotion");
        }""", dark)
        assert page.evaluate("getComputedStyle(document.body).backgroundColor") == rgb("bg", dark)
        button = page.locator("#createConnection")
        styles = button.evaluate("""b => {
          const s = getComputedStyle(b);
          return [s.backgroundColor, s.color, s.borderRadius, s.transitionDuration];
        }""")
        assert styles == [rgb("primary", dark), rgb("on-primary", dark),
                          f"{values['size']['radius']}px", "0s"], styles
        for tone,color in (("success","success"),("warning","warn"),("failure","failure")):
            page.evaluate("t=>feedback('测试',t)",tone)
            assert page.locator("#feedback").evaluate("""(node,expected)=>{
                const r=node.getBoundingClientRect();
                return getComputedStyle(node).pointerEvents==="none" &&
                    getComputedStyle(node).color===expected &&
                    Math.abs((r.left+r.right)/2-innerWidth/2)<1 &&
                    r.bottom < innerHeight-24 && node.querySelectorAll("svg").length===1;
            }""",rgb(color,dark))
        page.evaluate("document.getElementById('feedback').hidePopover()")
        page.evaluate('document.documentElement.classList.remove("noMotion")')
        duration = button.evaluate("b => parseFloat(getComputedStyle(b).transitionDuration)")
        assert duration * 1000 == values["time"]["feedback"], duration
        page.emulate_media(reduced_motion="reduce")
        assert button.evaluate("b => getComputedStyle(b).transitionDuration") == "0s"
        page.emulate_media(reduced_motion="no-preference")
    browser.close()
print("PASS shared light/dark surfaces and control geometry, app and OS reduced motion")
