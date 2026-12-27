"""Build an offline contact sheet from fdshell's synthetic GPU probes only."""
import argparse
import hashlib
import json
from pathlib import Path
import re
import shutil
import struct

from check_controls import ROOT, main as audit


# Control identity comes from the constructor, not the visible label or locale.
FAMILIES = {
    "标签与分段": r"\b(?:theme::(?:segments|presets)|documents)\(",
    "菜单与选择": r"\b(?:combo|choice|popup_row|popup_option|theme::option|menu_item|picker_face|compact_option|disclosure)\(",
    "侧栏与列表": r"\b(?:Slide::(?:new|menu)|sections|styled_row|table_row|navigation_click|tile|surface|band)\(",
    "输入与数值": r"\b(?:entry|key_recorder|field_frame|inline_number|number|form_lines|field_face|seconds|time_columns)\(",
    "搜索": r"\b(?:search_box|search_input|search_field|connection_search|search_face)\(",
    "开关与勾选": r"\b(?:checkbox|paint_switch|toggle_switch|ui::option)\(",
    "操作": r"\b(?:action|plain|primary|secondary|danger|icon_button|page_arrow)\(",
    "面板": r"\b(?:modal|dialog|panel_dialog|popup_frame|theme::popup)\(",
    "进度": r"\b(?:progress_line|progress_ring|loading_content|loading_panel|inline_loading|hold_content)\(",
}


def inventory(dest):
    audit()
    files = {}
    for path in sorted(ROOT.rglob("*.rs")):
        key = path.relative_to(ROOT).as_posix()
        if key == "ui/theme.rs" or key.startswith("ui/theme/"):
            continue
        text = path.read_text(encoding="utf-8")
        text = re.sub(r"(?ms)^([ \t]*)#\[test\].*?^\1\}", lambda m: "\n"*m[0].count("\n"), text)
        text = re.sub(r"(?m)^\s*//[^\n]*", lambda m: "\n"*m[0].count("\n"), text)
        calls = {}
        for label, pattern in FAMILIES.items():
            lines = [text.count("\n", 0, m.start())+1 for m in re.finditer(pattern, text)
                     if not text[max(0, m.start()-3):m.start()] == "fn "]
            if lines:
                calls[label] = lines
        files[key] = calls
    dest.write_text(json.dumps(files, ensure_ascii=False, indent=1)+"\n", encoding="utf-8")


def order(path):
    return [int(s) if s.isdigit() else s for s in re.split(r"(\d+)", path.name)]


# The existing "preview_mqtt" fixture covers all brokers and Docker. Its
# historical filename encodes the fixture width, not the functional area.
SCENES = {
    "docker": {1134, 614, 1133, 613, 1120, 723, 1122, 1222, 1198, 726},
    "queue": {1088, 1151, 522, 1064, 1056, 1074, 1076, 680, 681, 682, 683, 684},
    "settings": {1090, 1091, 1092, 1093, 1094, 1096},
    "floating": {888, 550, 552, 688, 825, 963, 1100},
    "reference": {1154, 1156, 637},
    "connections": {420, 422, 768},
}


def build(options):
    out = options.out
    out.mkdir(parents=True, exist_ok=True)
    inventory(out/"controls.json")
    sections = {}
    digest = {}
    pairs = 0
    matrix = {}
    for group in json.loads(Path(__file__).with_name("selector_cases.json").read_text(encoding="utf-8")).values():
        for key, width, labels, kind in group:
            matrix[key] = labels.replace("|", " · ")
    for name, root in [("frame", options.frames), ("pages", options.pages),
                       ("profiles", options.forms), ("matrix", options.matrix)]:
        (out/name).mkdir(exist_ok=True)
        for path in sorted(root.glob("*.png"), key=order):
            if not re.fullmatch(r"[A-Za-z0-9_.-]+", path.name):
                raise ValueError(path.name)
            data = path.read_bytes()
            width, height = struct.unpack(">II", data[16:24])
            if data[:8] != b"\x89PNG\r\n\x1a\n" or min(width, height) < 12:
                raise ValueError(path.name)
            key = name+"/"+path.name
            digest[key] = hashlib.sha256(data).hexdigest()
            shutil.copyfile(path, out/key)
            prefix = path.name.split("-")[0]
            if name == "matrix":
                tag = re.fullmatch(r"matrix-([a-z-]+)-(dark|light)-(\d+)", path.stem)
                prefix = "matrix-" + tag[1]
            elif prefix == "mqtt":
                size = int(path.stem.split("-")[1])
                prefix = next((k for k, widths in SCENES.items() if size in widths), "mqtt")
            elif name == "pages":
                prefix = "pages-"+prefix
            elif name == "profiles":
                prefix = name
            if prefix == "match":
                if path.name.endswith(".document.png"):
                    other = path.with_suffix("").with_suffix(".segment.png")
                    if data != other.read_bytes():
                        raise ValueError(f"rendered PNG mismatch {path.name}")
                    pairs += 1
                else:
                    continue
            sections.setdefault(prefix, []).append(key)
    for label in matrix:
        group = sections["matrix-"+label]
        for mode in ("light", "dark"):
            if len([p for p in group if "-"+mode+"-" in p]) < 18:
                raise ValueError(f"missing {label} {mode} controls")
    if pairs != 260:
        raise ValueError(f"expected 260 pairs, got {pairs}")
    (out/"sha256.json").write_text(json.dumps(digest, indent=1)+"\n", encoding="utf-8")
    html = TEMPLATE.replace("SECTION_DATA", json.dumps(sections, ensure_ascii=False))
    html = html.replace("MATRIX_NAMES", json.dumps(matrix, ensure_ascii=False).replace("<", r"\u003c"))
    (out/"index.html").write_text(html, encoding="utf-8")
    print(len(digest), "images", pairs, "identical pairs", len(sections), "groups")


TEMPLATE = """<!doctype html>
<html lang="zh"><meta charset="utf-8"><meta name="viewport" content="width=device-width">
<title>fdshell · 视觉核对</title>
<style>
:root{color-scheme:light dark;--line:light-dark(#ddd,#39393d)}
body{margin:0;font:14px system-ui;color:CanvasText}main{max-width:1080px;margin:auto;padding:22px}
nav,header{display:flex;flex-wrap:wrap;align-items:center;gap:10px}header{justify-content:space-between;padding-bottom:14px}
select,button{font:inherit;border:1px solid var(--line);border-radius:9px;padding:7px 10px;background:Canvas;color:inherit}
a{color:inherit}h1{font-size:19px;font-weight:600;margin:0}
figure{margin:22px 0}article{overflow:auto;text-align:center;border:1px solid var(--line);border-radius:14px;background:light-dark(#f5f5f7,#202023);padding:16px;min-height:200px}
img{display:block;max-width:100%;margin:10px auto}article.full img{max-width:none}
input[type=range]{width:100%;margin:14px 0}figcaption,small{font-variant-numeric:tabular-nums;color:light-dark(#595962,#bbb)}
</style>
<main><header><h1>fdshell　视觉核对</h1><small>0.1.62　·　原生 GPU 画面　　<a href="controls.json">组件清单</a>　<a href="sha256.json">文件校验</a></small></header>
<nav><select id="group" aria-label="组件"></select>
<button id="prev">← 上一帧</button><button id="next">下一帧 →</button>
<button id="scale">原始尺寸</button><span id="position"></span></nav>
<figure><article id="stage"><img alt="原生渲染帧" id="shot"><img alt="分段选择对照帧" id="pair"></article>
<input id="slider" type="range" aria-label="切换画面" min="0" value="0"><figcaption id="caption"></figcaption></figure>
<p>同位对照的上图走文档标签入口，下图走分段选择入口。相同输入的 260 组逐帧核对均已通过。左右键可换帧，原始尺寸可查看字形与色散。</p>
<small>滑动组使用各入口的标签和测试宽度，分别向右、向左拖动。页面组展示合成数据，未连接业务库。</small></main>
<script>
const data=SECTION_DATA;
const names={endcap:'首尾圆角与边距',filewindow:'文件窗口',artwork:'图标与轨道交叠',contact:'四边接触与离开',match:'同位对照',tabs:'工作区与审计',rail:'导航与搜索',choices:'标签列表',stroke:'双向拖动',audit:'审计筛选',presets:'时间预设',switch:'开关',form:'输入框与弹层',date:'日历与时间',type:'文字覆盖',incident:'色彩影响',through:'透射',startup:'启动',segment:'分段控件',warm:'首次拖动',release:'版本信息',profiles:'十种连接配置',mqtt:'MQTT 收发与属性',docker:'Docker 资源与部署',queue:'消息队列与二级面板',settings:'设置与菜单遮挡',floating:'材质与开关',reference:'速查库',connections:'新建与移动'};
const page={designer:'表设计器',form:'连接',mcp:'审计',mqtt:'MQTT',sql:'SQL',redis:'Redis',library:'速查库',terminal:'终端',transfer:'传输',preferences:'设置',sftp:'文件',two:'监控',loading:'加载',tables:'表',databases:'数据库'};
const el=id=>document.getElementById(id),g=el('group'),s=el('slider'),stage=el('stage');
for(const [key,label] of Object.entries(MATRIX_NAMES))names["matrix-"+key]="滑动 · "+label;
Object.keys(data).forEach(k=>g.add(new Option(names[k]||('页面 · '+(page[k.slice(6)]||k.slice(6))),k)));
function view(n){const a=data[g.value];s.max=a.length-1;s.value=Math.max(0,Math.min(+s.max,n));const f=a[+s.value];el('shot').src=f;
el('pair').style.display=g.value==='match'?'block':'none';if(g.value==='match')el('pair').src=f.replace('.document.','.segment.');
el('position').textContent=(+s.value+1)+' / '+a.length;el('caption').textContent=f;}
g.onchange=()=>view(0);s.oninput=()=>view(+s.value);
el('prev').onclick=()=>view(+s.value-1);el('next').onclick=()=>view(+s.value+1);
el('scale').onclick=()=>{el('scale').textContent=stage.classList.toggle('full')?'适应宽度':'原始尺寸'};
document.addEventListener('keydown',e=>{if(e.target===g||e.target===s)return;if(e.key==='ArrowLeft')el('prev').click();if(e.key==='ArrowRight')el('next').click()});
g.value='match';view(data.match.findIndex(x=>x.endsWith('light-200-9.document.png')));
</script></html>"""


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    for key in ("frames", "pages", "forms", "matrix", "out"):
        parser.add_argument(key, type=Path)
    build(parser.parse_args())
