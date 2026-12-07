#!/usr/bin/env python3
"""Writes the blank Word, Excel and PowerPoint files that FlyExplorer puts in its
Templates folder on first launch (assets/templates/). Each is the smallest package
the Office apps open without a repair prompt. Run it again only to change them.
"""

import argparse
import pathlib
import zipfile

# ---- settings ---- #

# Fixed timestamps keep the output byte-identical between runs.
ZIP_TIMESTAMP = (2026, 1, 1, 0, 0, 0)
XML_HEAD = '<?xml version="1.0" encoding="UTF-8" standalone="yes"?>\n'
NS_PACKAGE_RELS = "http://schemas.openxmlformats.org/package/2006/relationships"
NS_CONTENT_TYPES = "http://schemas.openxmlformats.org/package/2006/content-types"
NS_DOC_RELS = "http://schemas.openxmlformats.org/officeDocument/2006/relationships"
NS_DRAWING = "http://schemas.openxmlformats.org/drawingml/2006/main"
NS_PRESENTATION = "http://schemas.openxmlformats.org/presentationml/2006/main"
REL_OFFICE_DOCUMENT = f"{NS_DOC_RELS}/officeDocument"
CT_RELS = "application/vnd.openxmlformats-package.relationships+xml"
CT_XML = "application/xml"


# ---- helpers: package parts ---- #

def content_types(overrides):
    """[Content_Types].xml with the default rels/xml types and one override per part."""
    lines = [
        f'<Types xmlns="{NS_CONTENT_TYPES}">',
        f'<Default Extension="rels" ContentType="{CT_RELS}"/>',
        f'<Default Extension="xml" ContentType="{CT_XML}"/>',
    ]
    for part_name, content_type in overrides:
        lines.append(f'<Override PartName="{part_name}" ContentType="{content_type}"/>')
    lines.append("</Types>")
    return XML_HEAD + "".join(lines)


def relationships(rels):
    """A .rels part from (id, type, target) triples."""
    lines = [f'<Relationships xmlns="{NS_PACKAGE_RELS}">']
    for rel_id, rel_type, target in rels:
        lines.append(f'<Relationship Id="{rel_id}" Type="{rel_type}" Target="{target}"/>')
    lines.append("</Relationships>")
    return XML_HEAD + "".join(lines)


def write_package(path, parts):
    """Zips (name, text) parts in order; [Content_Types].xml must come first."""
    with zipfile.ZipFile(path, "w", zipfile.ZIP_DEFLATED) as archive:
        for part_name, text in parts:
            info = zipfile.ZipInfo(part_name, date_time=ZIP_TIMESTAMP)
            info.compress_type = zipfile.ZIP_DEFLATED
            info.external_attr = 0o644 << 16
            archive.writestr(info, text.encode("utf-8"))


# ---- helpers: shared theme ---- #

def theme_xml():
    """A complete Office theme: PowerPoint refuses a presentation whose theme lacks any
    of the colour, font or format schemes."""
    colors = [
        ("dk1", '<a:sysClr val="windowText" lastClr="000000"/>'),
        ("lt1", '<a:sysClr val="window" lastClr="FFFFFF"/>'),
        ("dk2", '<a:srgbClr val="0E2841"/>'),
        ("lt2", '<a:srgbClr val="E8E8E8"/>'),
        ("accent1", '<a:srgbClr val="156082"/>'),
        ("accent2", '<a:srgbClr val="E97132"/>'),
        ("accent3", '<a:srgbClr val="196B24"/>'),
        ("accent4", '<a:srgbClr val="0F9ED5"/>'),
        ("accent5", '<a:srgbClr val="A02B93"/>'),
        ("accent6", '<a:srgbClr val="4EA72E"/>'),
        ("hlink", '<a:srgbClr val="467886"/>'),
        ("folHlink", '<a:srgbClr val="96607D"/>'),
    ]
    color_scheme = "".join(f"<a:{name}>{value}</a:{name}>" for name, value in colors)
    solid_fill = '<a:solidFill><a:schemeClr val="phClr"/></a:solidFill>'
    line = f'<a:ln w="12700">{solid_fill}</a:ln>'
    effect = "<a:effectStyle><a:effectLst/></a:effectStyle>"
    return (
        XML_HEAD
        + f'<a:theme xmlns:a="{NS_DRAWING}" name="Office Theme"><a:themeElements>'
        + f'<a:clrScheme name="Office">{color_scheme}</a:clrScheme>'
        + '<a:fontScheme name="Office">'
        + '<a:majorFont><a:latin typeface="Aptos Display"/><a:ea typeface=""/><a:cs typeface=""/></a:majorFont>'
        + '<a:minorFont><a:latin typeface="Aptos"/><a:ea typeface=""/><a:cs typeface=""/></a:minorFont>'
        + "</a:fontScheme>"
        + '<a:fmtScheme name="Office">'
        + f"<a:fillStyleLst>{solid_fill * 3}</a:fillStyleLst>"
        + f"<a:lnStyleLst>{line * 3}</a:lnStyleLst>"
        + f"<a:effectStyleLst>{effect * 3}</a:effectStyleLst>"
        + f"<a:bgFillStyleLst>{solid_fill * 3}</a:bgFillStyleLst>"
        + "</a:fmtScheme>"
        + "</a:themeElements></a:theme>"
    )


# ---- builders: Word ---- #

def word_parts():
    ns_word = "http://schemas.openxmlformats.org/wordprocessingml/2006/main"
    document = (
        XML_HEAD
        + f'<w:document xmlns:w="{ns_word}" xmlns:r="{NS_DOC_RELS}"><w:body><w:p/>'
        + '<w:sectPr><w:pgSz w:w="12240" w:h="15840"/>'
        + '<w:pgMar w:top="1440" w:right="1440" w:bottom="1440" w:left="1440" w:header="720" w:footer="720" w:gutter="0"/>'
        + "</w:sectPr></w:body></w:document>"
    )
    styles = (
        XML_HEAD
        + f'<w:styles xmlns:w="{ns_word}"><w:docDefaults>'
        + '<w:rPrDefault><w:rPr><w:rFonts w:ascii="Aptos" w:hAnsi="Aptos" w:eastAsia="Aptos" w:cs="Aptos"/>'
        + '<w:sz w:val="24"/><w:szCs w:val="24"/><w:lang w:val="en-US"/></w:rPr></w:rPrDefault>'
        + '<w:pPrDefault><w:pPr><w:spacing w:after="160" w:line="278" w:lineRule="auto"/></w:pPr></w:pPrDefault>'
        + "</w:docDefaults>"
        + '<w:style w:type="paragraph" w:default="1" w:styleId="Normal"><w:name w:val="Normal"/><w:qFormat/></w:style>'
        + "</w:styles>"
    )
    # Without compatibilityMode 15 Word opens the file in Compatibility Mode.
    settings = (
        XML_HEAD
        + f'<w:settings xmlns:w="{ns_word}"><w:defaultTabStop w:val="720"/><w:compat>'
        + '<w:compatSetting w:name="compatibilityMode" w:uri="http://schemas.microsoft.com/office/word" w:val="15"/>'
        + "</w:compat></w:settings>"
    )
    word_main = "application/vnd.openxmlformats-officedocument.wordprocessingml"
    return [
        ("[Content_Types].xml", content_types([
            ("/word/document.xml", f"{word_main}.document.main+xml"),
            ("/word/styles.xml", f"{word_main}.styles+xml"),
            ("/word/settings.xml", f"{word_main}.settings+xml"),
        ])),
        ("_rels/.rels", relationships([("rId1", REL_OFFICE_DOCUMENT, "word/document.xml")])),
        ("word/document.xml", document),
        ("word/_rels/document.xml.rels", relationships([
            ("rId1", f"{NS_DOC_RELS}/styles", "styles.xml"),
            ("rId2", f"{NS_DOC_RELS}/settings", "settings.xml"),
        ])),
        ("word/styles.xml", styles),
        ("word/settings.xml", settings),
    ]


# ---- builders: Excel ---- #

def excel_parts():
    ns_sheet = "http://schemas.openxmlformats.org/spreadsheetml/2006/main"
    workbook = (
        XML_HEAD
        + f'<workbook xmlns="{ns_sheet}" xmlns:r="{NS_DOC_RELS}">'
        + '<sheets><sheet name="Sheet1" sheetId="1" r:id="rId1"/></sheets></workbook>'
    )
    sheet = XML_HEAD + f'<worksheet xmlns="{ns_sheet}"><sheetData/></worksheet>'
    styles = (
        XML_HEAD
        + f'<styleSheet xmlns="{ns_sheet}">'
        + '<fonts count="1"><font><sz val="12"/><name val="Aptos Narrow"/><family val="2"/></font></fonts>'
        + '<fills count="2"><fill><patternFill patternType="none"/></fill><fill><patternFill patternType="gray125"/></fill></fills>'
        + '<borders count="1"><border><left/><right/><top/><bottom/><diagonal/></border></borders>'
        + '<cellStyleXfs count="1"><xf numFmtId="0" fontId="0" fillId="0" borderId="0"/></cellStyleXfs>'
        + '<cellXfs count="1"><xf numFmtId="0" fontId="0" fillId="0" borderId="0" xfId="0"/></cellXfs>'
        + '<cellStyles count="1"><cellStyle name="Normal" xfId="0" builtinId="0"/></cellStyles>'
        + "</styleSheet>"
    )
    sheet_main = "application/vnd.openxmlformats-officedocument.spreadsheetml"
    return [
        ("[Content_Types].xml", content_types([
            ("/xl/workbook.xml", f"{sheet_main}.sheet.main+xml"),
            ("/xl/worksheets/sheet1.xml", f"{sheet_main}.worksheet+xml"),
            ("/xl/styles.xml", f"{sheet_main}.styles+xml"),
        ])),
        ("_rels/.rels", relationships([("rId1", REL_OFFICE_DOCUMENT, "xl/workbook.xml")])),
        ("xl/workbook.xml", workbook),
        ("xl/_rels/workbook.xml.rels", relationships([
            ("rId1", f"{NS_DOC_RELS}/worksheet", "worksheets/sheet1.xml"),
            ("rId2", f"{NS_DOC_RELS}/styles", "styles.xml"),
        ])),
        ("xl/worksheets/sheet1.xml", sheet),
        ("xl/styles.xml", styles),
    ]


# ---- builders: PowerPoint ---- #

def powerpoint_parts():
    namespaces = f'xmlns:a="{NS_DRAWING}" xmlns:r="{NS_DOC_RELS}" xmlns:p="{NS_PRESENTATION}"'
    group_props = (
        '<p:nvGrpSpPr><p:cNvPr id="1" name=""/><p:cNvGrpSpPr/><p:nvPr/></p:nvGrpSpPr>'
        '<p:grpSpPr><a:xfrm><a:off x="0" y="0"/><a:ext cx="0" cy="0"/>'
        '<a:chOff x="0" y="0"/><a:chExt cx="0" cy="0"/></a:xfrm></p:grpSpPr>'
    )

    def placeholder(shape_id, name, kind, x_pos, y_pos, width, height):
        return (
            f'<p:sp><p:nvSpPr><p:cNvPr id="{shape_id}" name="{name}"/>'
            '<p:cNvSpPr><a:spLocks noGrp="1"/></p:cNvSpPr>'
            f'<p:nvPr><p:ph type="{kind}"/></p:nvPr></p:nvSpPr>'
            f'<p:spPr><a:xfrm><a:off x="{x_pos}" y="{y_pos}"/><a:ext cx="{width}" cy="{height}"/></a:xfrm></p:spPr>'
            '<p:txBody><a:bodyPr/><a:lstStyle/><a:p><a:endParaRPr lang="en-US"/></a:p></p:txBody></p:sp>'
        )

    def title_layout_placeholder(shape_id, name, ph_attrs, y_pos, height, anchor, size):
        """A centred title-slide placeholder. `ph_attrs` is the <p:ph> attribute list: a
        subtitle needs idx="1", or PowerPoint ties the slide's subtitle to the title box."""
        return (
            f'<p:sp><p:nvSpPr><p:cNvPr id="{shape_id}" name="{name}"/>'
            '<p:cNvSpPr><a:spLocks noGrp="1"/></p:cNvSpPr>'
            f'<p:nvPr><p:ph {ph_attrs}/></p:nvPr></p:nvSpPr>'
            f'<p:spPr><a:xfrm><a:off x="1524000" y="{y_pos}"/><a:ext cx="9144000" cy="{height}"/></a:xfrm></p:spPr>'
            f'<p:txBody><a:bodyPr anchor="{anchor}"/><a:lstStyle><a:lvl1pPr marL="0" indent="0" algn="ctr">'
            f'<a:buNone/><a:defRPr sz="{size}"/></a:lvl1pPr></a:lstStyle>'
            '<a:p><a:endParaRPr lang="en-US"/></a:p></p:txBody></p:sp>'
        )

    def slide_placeholder(shape_id, name, ph_attrs):
        """A slide placeholder that takes its position and look from the layout."""
        return (
            f'<p:sp><p:nvSpPr><p:cNvPr id="{shape_id}" name="{name}"/>'
            '<p:cNvSpPr><a:spLocks noGrp="1"/></p:cNvSpPr>'
            f'<p:nvPr><p:ph {ph_attrs}/></p:nvPr></p:nvSpPr><p:spPr/>'
            '<p:txBody><a:bodyPr/><a:lstStyle/><a:p><a:endParaRPr lang="en-US"/></a:p></p:txBody></p:sp>'
        )

    color_map = (
        '<p:clrMap bg1="lt1" tx1="dk1" bg2="lt2" tx2="dk2" accent1="accent1" accent2="accent2" '
        'accent3="accent3" accent4="accent4" accent5="accent5" accent6="accent6" hlink="hlink" folHlink="folHlink"/>'
    )
    master = (
        XML_HEAD
        + f"<p:sldMaster {namespaces}><p:cSld><p:bg><p:bgRef idx=\"1001\"><a:schemeClr val=\"bg1\"/></p:bgRef></p:bg>"
        + f"<p:spTree>{group_props}"
        + placeholder(2, "Title Placeholder 1", "title", 838200, 365125, 10515600, 1325563)
        + placeholder(3, "Text Placeholder 2", "body", 838200, 1825625, 10515600, 4351338)
        + "</p:spTree></p:cSld>"
        + color_map
        + '<p:sldLayoutIdLst><p:sldLayoutId id="2147483649" r:id="rId1"/></p:sldLayoutIdLst>'
        + "<p:txStyles>"
        + '<p:titleStyle><a:lvl1pPr><a:defRPr sz="4400"><a:solidFill><a:schemeClr val="tx1"/></a:solidFill>'
        + '<a:latin typeface="+mj-lt"/></a:defRPr></a:lvl1pPr></p:titleStyle>'
        + '<p:bodyStyle><a:lvl1pPr><a:defRPr sz="2800"><a:solidFill><a:schemeClr val="tx1"/></a:solidFill>'
        + '<a:latin typeface="+mn-lt"/></a:defRPr></a:lvl1pPr></p:bodyStyle>'
        + '<p:otherStyle><a:lvl1pPr><a:defRPr sz="1800"><a:solidFill><a:schemeClr val="tx1"/></a:solidFill>'
        + '<a:latin typeface="+mn-lt"/></a:defRPr></a:lvl1pPr></p:otherStyle>'
        + "</p:txStyles></p:sldMaster>"
    )
    layout = (
        XML_HEAD
        + f'<p:sldLayout {namespaces} type="title" preserve="1"><p:cSld name="Title Slide">'
        + f"<p:spTree>{group_props}"
        + title_layout_placeholder(2, "Title 1", 'type="ctrTitle"', 1122363, 2387600, "b", 6000)
        + title_layout_placeholder(3, "Subtitle 2", 'type="subTitle" idx="1"', 3602038, 1655762, "t", 2400)
        + "</p:spTree></p:cSld><p:clrMapOvr><a:masterClrMapping/></p:clrMapOvr></p:sldLayout>"
    )
    slide = (
        XML_HEAD
        + f"<p:sld {namespaces}><p:cSld><p:spTree>{group_props}"
        + slide_placeholder(2, "Title 1", 'type="ctrTitle"')
        + slide_placeholder(3, "Subtitle 2", 'type="subTitle" idx="1"')
        + "</p:spTree></p:cSld><p:clrMapOvr><a:masterClrMapping/></p:clrMapOvr></p:sld>"
    )
    presentation = (
        XML_HEAD
        + f'<p:presentation {namespaces} saveSubsetFonts="1">'
        + '<p:sldMasterIdLst><p:sldMasterId id="2147483648" r:id="rId1"/></p:sldMasterIdLst>'
        + '<p:sldIdLst><p:sldId id="256" r:id="rId2"/></p:sldIdLst>'
        + '<p:sldSz cx="12192000" cy="6858000"/><p:notesSz cx="6858000" cy="9144000"/>'
        + "</p:presentation>"
    )
    ppt_main = "application/vnd.openxmlformats-officedocument.presentationml"
    rel_layout = f"{NS_DOC_RELS}/slideLayout"
    return [
        ("[Content_Types].xml", content_types([
            ("/ppt/presentation.xml", f"{ppt_main}.presentation.main+xml"),
            ("/ppt/slideMasters/slideMaster1.xml", f"{ppt_main}.slideMaster+xml"),
            ("/ppt/slideLayouts/slideLayout1.xml", f"{ppt_main}.slideLayout+xml"),
            ("/ppt/slides/slide1.xml", f"{ppt_main}.slide+xml"),
            ("/ppt/theme/theme1.xml", "application/vnd.openxmlformats-officedocument.theme+xml"),
        ])),
        ("_rels/.rels", relationships([("rId1", REL_OFFICE_DOCUMENT, "ppt/presentation.xml")])),
        ("ppt/presentation.xml", presentation),
        ("ppt/_rels/presentation.xml.rels", relationships([
            ("rId1", f"{NS_DOC_RELS}/slideMaster", "slideMasters/slideMaster1.xml"),
            ("rId2", f"{NS_DOC_RELS}/slide", "slides/slide1.xml"),
            ("rId3", f"{NS_DOC_RELS}/theme", "theme/theme1.xml"),
        ])),
        ("ppt/slideMasters/slideMaster1.xml", master),
        ("ppt/slideMasters/_rels/slideMaster1.xml.rels", relationships([
            ("rId1", rel_layout, "../slideLayouts/slideLayout1.xml"),
            ("rId2", f"{NS_DOC_RELS}/theme", "../theme/theme1.xml"),
        ])),
        ("ppt/slideLayouts/slideLayout1.xml", layout),
        ("ppt/slideLayouts/_rels/slideLayout1.xml.rels", relationships([
            ("rId1", f"{NS_DOC_RELS}/slideMaster", "../slideMasters/slideMaster1.xml"),
        ])),
        ("ppt/slides/slide1.xml", slide),
        ("ppt/slides/_rels/slide1.xml.rels", relationships([
            ("rId1", rel_layout, "../slideLayouts/slideLayout1.xml"),
        ])),
        ("ppt/theme/theme1.xml", theme_xml()),
    ]


# ---- arguments ---- #

parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument(
    "--out",
    type=pathlib.Path,
    default=pathlib.Path(__file__).resolve().parent.parent / "assets" / "templates",
    help="folder to write the three files to",
)
args = parser.parse_args()

# ---- output: template files ---- #

args.out.mkdir(parents=True, exist_ok=True)
outputs = [
    ("Word Document.docx", word_parts()),
    ("Excel Workbook.xlsx", excel_parts()),
    ("PowerPoint Presentation.pptx", powerpoint_parts()),
]
for file_name, parts in outputs:
    target = args.out / file_name
    write_package(target, parts)
    print(f"{target} ({target.stat().st_size} bytes)")
