"""Check generated or local EPUBs in temporary X4 emulator libraries."""

import argparse
import csv
import hashlib
from pathlib import Path
import re
import shutil
import struct
import subprocess
import sys
import tempfile
from zipfile import ZIP_DEFLATED, ZipFile, ZipInfo

TEXT = {
    "en": "The wind changed in the afternoon. We followed the river upstream and watched the reflection of the trees on the water. ",
    "ru": "Ветер переменился после обеда. Мы шли вдоль берега, смотрели на отражение деревьев в воде и ждали, когда зажгётся маяк. ",
}
CASES = ("plain", "styles", "inline", "combined", "long", "wide", "stored", "many")


def make(path, lang, case):
    # Stored is the same book with only the second chapter left uncompressed.
    stored = case == "stored"
    if stored:
        case = "combined"
    # The additional styles never match. Plain and styles must paginate identically.
    css = "p { text-indent: 1em }\n"
    if case in ("styles", "combined"):
        css += "".join(
            f"p.unused{n:04d} {{ margin-left: 1em; margin-right: 1em; font-weight: bold; text-align: left }}\n"
            for n in range(511)
        )
    sentence = TEXT[lang]
    if case in ("inline", "combined"):
        sentence = (
            " ".join(f"<em>{w}</em>" if i % 2 else w for i, w in enumerate(sentence.split())) + " "
        )
    # Number of spine items, paragraphs per item and sentences per paragraph.
    count, paragraphs, repeats = {
        "many": (4097, 0, 0),
        "wide": (1, 1024, 3),
        "long": (2, 6, 32),
    }.get(case, (2, 64, 3))
    body = f"<p>{sentence * repeats}</p>\n" * paragraphs
    manifest = []
    toc = []
    spine = []
    with ZipFile(path, "w") as archive:

        def add(name, text):
            info = ZipInfo(name)
            if name != "mimetype" and not (stored and name == "1.xhtml"):
                info.compress_type = ZIP_DEFLATED
            archive.writestr(info, text)

        def html(title, content):
            return (
                f'<html xmlns="http://www.w3.org/1999/xhtml" xmlns:epub="http://www.idpf.org/2007/ops" xml:lang="{lang}">'
                f'<head><title>{title}</title><link href="s.css" rel="stylesheet" type="text/css"/></head>'
                f"<body>{content}</body></html>"
            )

        add("mimetype", "application/epub+zip")
        add(
            "META-INF/container.xml",
            '<container version="1.0" xmlns="urn:oasis:names:tc:opendocument:xmlns:container">'
            '<rootfiles><rootfile full-path="package.opf" media-type="application/oebps-package+xml"/></rootfiles></container>',
        )
        add("s.css", css)
        for i in range(count):
            title = f"Section {i + 1}"
            add(f"{i}.xhtml", html(title, f"<h1>{title}</h1>{body}"))
            manifest.append(
                f'<item id="c{i}" href="{i}.xhtml" media-type="application/xhtml+xml"/>'
            )
            spine.append(f'<itemref idref="c{i}"/>')
            if i in (0, count - 1):
                toc.append(f'<li><a href="{i}.xhtml">{title}</a></li>')
        add("nav.xhtml", html("Contents", f'<nav epub:type="toc"><ol>{"".join(toc)}</ol></nav>'))
        add(
            "package.opf",
            '<package xmlns="http://www.idpf.org/2007/opf" version="3.0" unique-identifier="uid">'
            '<metadata xmlns:dc="http://purl.org/dc/elements/1.1/">'
            f'<dc:identifier id="uid">urn:paperpaw:{lang}-{case}</dc:identifier>'
            f"<dc:title>Probe {lang} {case}</dc:title><dc:language>{lang}</dc:language>"
            '<meta property="dcterms:modified">2026-01-01T00:00:00Z</meta></metadata><manifest>'
            '<item id="css" href="s.css" media-type="text/css"/>'
            '<item id="nav" href="nav.xhtml" media-type="application/xhtml+xml" properties="nav"/>'
            f"{''.join(manifest)}</manifest><spine>{''.join(spine)}</spine></package>",
        )
    return count


OPEN = "wait:5000,run:core.library,wait:3800,step:pre,confirm,wait:3500,step:open,describe"
TURN = "page-forward,step:turn,wait:1100,step:ahead,page-forward,step:next,wait:1100,step:ahead2"
END = b"\xff" * 8


def run(args, card, script):
    result = subprocess.run(
        [
            args.emulator,
            "--headless",
            "--profile",
            "xteink-x4",
            "--network",
            "fixtures",
            "--heap-budget",
            str(args.heap),
            "--library",
            card,
            "--set",
            "help.show=false",
            "--set",
            "core.sleep-after=0",
            "--set",
            f"core.font-size={args.pt}",
            "--script",
            script,
        ],
        text=True,
        stdout=subprocess.PIPE,
        stderr=subprocess.STDOUT,
        timeout=120,
        check=True,
    )
    log = result.stdout
    return log, dict(re.findall(r"^step (\w+): peak ([\d.]+) KiB", log, re.M))


def probe(args, card, lang, case, source=None):
    book = card / "books/book.epub"
    book.parent.mkdir()
    if source is None:
        sections = make(book, lang, case)
    else:
        shutil.copyfile(source, book)
        sections = None
    data = card / ".paperpaw"
    setup = data / "plugins/setup/done"
    setup.parent.mkdir(parents=True)
    setup.touch()
    if lang == "ru" or source:
        shutil.copytree(args.ru_pack, card / "plugins/hyphenation-ru")

    # The many-section case tests the package directory alone.
    # The wide chapter exceeds 1,800 pages at 16 pt. Allow an hour of
    # simulated time for generated books at one page per callback.
    wait = 21_800_000 if source else 3_600_000
    script = OPEN if case == "many" else f"{OPEN},{TURN},wait:{wait},step:count,describe"
    log, peaks = run(args, card, script)
    files = list((data / "plugins/reader").glob("pages-*.bin"))
    index = files[0].read_bytes() if len(files) == 1 else b""
    complete = index.endswith(END)
    pages = len(index) // 8 - int(complete)
    spine = next(data.rglob("spine.bin"), None)
    size = spine.stat().st_size if spine else 0
    status = "ok"
    if "Not enough memory" in log:
        status = "oom"
    elif "screen reader.screen," not in log or "open" not in peaks:
        status = "open-failed"
    elif sections is not None and size != sections * 8:
        status = "bad-spine"
    elif case != "many":
        if len(files) != 1 or len(index) % 8:
            status = "bad-index"
        elif not complete:
            status = "partial"
        else:
            starts = list(struct.iter_unpack("<II", index[:-8]))
            if (
                not starts
                or any(a >= b for a, b in zip(starts, starts[1:]))
                or (sections is not None and {s for s, _ in starts} != set(range(sections)))
            ):
                status = "bad-starts"
            elif source is None and f'"3 / {pages}"' not in log:
                status = "wrong-page"
    reopened = {}
    if source and status == "ok":
        log, reopened = run(args, card, f"{OPEN},page-back,wait:2000,step:back,describe")
        if "Not enough memory" in log or "screen reader.screen," not in log or "back" not in reopened:
            status = "reopen-failed"
        elif files[0].read_bytes() != index:
            status = "changed-index"
    digest = hashlib.sha256(index).hexdigest() if index else ""
    return [
        lang,
        case,
        args.pt,
        args.heap,
        status,
        size // 8,
        peaks.get("open", ""),
        peaks.get("count", ""),
        pages,
        int(complete),
        digest,
    ] + ([peaks.get("turn", ""), reopened.get("open", "")] if source else [])


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("emulator", type=Path)
    parser.add_argument("--ru-pack", type=Path, required=True, help="directory of hyphenation-ru")
    parser.add_argument("--heap", type=int, default=256, help="emulator heap limit in KiB")
    parser.add_argument("--pt", type=int, default=7)
    inputs = parser.add_mutually_exclusive_group()
    inputs.add_argument("--case", choices=CASES, action="append", help="repeat to select cases")
    inputs.add_argument("--book", type=Path, action="append", help="repeat for private EPUBs, numbered in order")
    args = parser.parse_args()
    if not (args.ru_pack / "hyphenation/ru.pphp").is_file():
        parser.error("--ru-pack must contain hyphenation/ru.pphp")
    writer = csv.writer(sys.stdout, lineterminator="\n")
    writer.writerow(
        [
            "lang",
            "case",
            "pt",
            "heap_kib",
            "status",
            "spine_entries",
            "open_kib",
            "count_kib",
            "starts",
            "complete",
            "index_sha256",
        ] + (["first_turn_kib", "reopen_kib"] if args.book else [])
    )
    if args.book:
        cases = [("auto", str(i), path) for i, path in enumerate(args.book, 1)]
    else:
        cases = [(lang, case, None) for lang in TEXT for case in args.case or CASES]
    failed = False
    for lang, case, source in cases:
        with tempfile.TemporaryDirectory() as tmp:
            row = probe(args, Path(tmp), lang, case, source)
        writer.writerow(row)
        failed |= row[4] != "ok"
    return int(failed)


if __name__ == "__main__":
    sys.exit(main())
