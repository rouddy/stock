"""네트워크와 개인 자료 없이 종목 식별 테스트용 KB 잔고 파일을 다시 만든다."""
from pathlib import Path
from xml.sax.saxutils import escape
from zipfile import ZipFile, ZipInfo, ZIP_DEFLATED

ROOT = Path(__file__).resolve().parent
HEAD = ["구분", "계좌번호", "종목명", "구분", "잔고수량", "평가금액", "티커"]
COHR = ["외화주식", "0001-01", "코히어런트", "USD", 2, 300000]
MRVL = ["외화주식", "0002-01", "마벨 테크놀로지 그룹", "USD", 1, 150000, ""]
FILES = {
    "kb_cohr": [COHR + [""]],
    "kb_cohr_code": [COHR + ["COHR.K"]],
    "kb_marvell": [MRVL],
    "kb_unresolved_four": [
        ["주식", "0002-01", "KODEX 글로벌로봇(합성)", "KRW", 3, 90000, ""],
        ["주식", "0002-01", "RISE 글로벌원자력", "KRW", 4, 80000, ""],
        MRVL,
        ["외화주식", "0002-01", "제너레이트 바이오메디슨스", "USD", 2, 75000, ""],
        ["예수금", "0002-01", "원화예수금", "KRW", 5000, 5000, ""],
        ["주식", "0002-01", "잔고 없는 주식", "KRW", 0, 0, ""],
    ],
    "kb_numeric": [
        ["주식", "0003-01", "숫자 셀", "KRW", 1, 100, 5930],
        ["주식", "0003-01", "문자 셀", "KRW", 1, 110, "5930"],
        ["주식", "0003-01", "증권사 접두사", "KRW", 1, 120, "A005930"],
        ["주식", "0003-01", "거래소 접미사", "KRW", 1, 130, "005930.KS"],
        ["외화주식", "0003-01", "해외 숫자 종목", "USD", 1, 1500, "5930.T"],
    ],
}


def cell(ref, item):
    if isinstance(item, int):
        return f'<c r="{ref}"><v>{item}</v></c>'
    return f'<c r="{ref}" t="inlineStr"><is><t>{escape(item)}</t></is></c>'


def sheet(data):
    rows = []
    for i, row in enumerate([HEAD, *data], 1):
        cells = "".join(cell(f"{col}{i}", value) for col, value in zip("ABCDEFG", row))
        rows.append(f'<row r="{i}">{cells}</row>')
    return ('<worksheet xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main">'
            f'<sheetData>{"".join(rows)}</sheetData></worksheet>').encode()


with ZipFile(ROOT / "multi_currency_holdings.xlsx") as base:
    for name, data in FILES.items():
        with ZipFile(ROOT / f"{name}.xlsx", "w") as out:
            for path in base.namelist():
                body = sheet(data) if path == "xl/worksheets/sheet1.xml" else base.read(path)
                out.writestr(ZipInfo(path), body, compress_type=ZIP_DEFLATED)
