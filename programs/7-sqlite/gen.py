"""Writes data.milo: the SQL of query.sql as words of four bytes, with a zero at the end."""

import sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
sql = (HERE / (sys.argv[1] if sys.argv[1:] else "query.sql")).read_bytes()
sql += b"\0" * (4 - len(sql) % 4)
words = [str(int.from_bytes(sql[i : i + 4], "little")) for i in range(0, len(sql), 4)]
(HERE / "data.milo").write_text("sql := [" + ", ".join(words) + "]\n")
