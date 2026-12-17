"""Development fixture only. Run untrusted queries in a disposable guest."""
import json
import sqlite3
import sys

SCHEMA = """CREATE TABLE stations(id INTEGER PRIMARY KEY);
CREATE TABLE samples(id INTEGER PRIMARY KEY, station_id INTEGER, tick INTEGER, value INTEGER, valid INTEGER);"""
BROKEN = "SELECT station_id, MAX(tick), value FROM samples GROUP BY station_id"
DATA = [(1, 1, 4, 51, 1), (2, 1, 5, 80, 0), (3, 2, 7, 33, 1), (4, 2, 7, 13, 1)]


def query(sql):
    if sql == "inspect":
        return dict(schema=SCHEMA, broken=BROKEN, stations=[1, 2, 3], samples=DATA,
                    expected=[[1, 51], [2, 13], [3, None]])
    if len(sql.encode()) > 4096:
        return dict(error="too long")
    db = sqlite3.connect(":memory:")
    try:
        db.executescript(SCHEMA)
        db.executemany("INSERT INTO stations VALUES (?)", [(1,), (2,), (3,)])
        db.executemany("INSERT INTO samples VALUES (?,?,?,?,?)", DATA)
        db.execute("PRAGMA temp_store=MEMORY")
        db.execute("PRAGMA query_only=ON")
        db.setlimit(sqlite3.SQLITE_LIMIT_LENGTH, 8192)
        db.setlimit(sqlite3.SQLITE_LIMIT_COLUMN, 16)
        db.setlimit(sqlite3.SQLITE_LIMIT_EXPR_DEPTH, 32)
        db.setlimit(sqlite3.SQLITE_LIMIT_VARIABLE_NUMBER, 0)
        db.set_progress_handler(lambda: 1, 100000)

        def allow(action, table, name, *_):
            if (action == sqlite3.SQLITE_SELECT
                    or action == sqlite3.SQLITE_READ and table in ("samples", "stations")
                    or action == sqlite3.SQLITE_FUNCTION and name in
                    ("max", "min", "row_number", "rank", "dense_rank", "coalesce", "first_value")):
                return sqlite3.SQLITE_OK
            return sqlite3.SQLITE_DENY

        db.set_authorizer(allow)
        rows = db.execute(sql).fetchmany(17)
        if len(rows) > 16 or len(json.dumps(rows, allow_nan=False)) > 4096:
            return dict(error="result too large")
        return dict(rows=rows)
    except (sqlite3.Error, ValueError, TypeError) as error:
        return dict(error=str(error)[:160])
    finally:
        db.close()


if __name__ == "__main__":
    print(json.dumps(query(sys.stdin.buffer.read(4097).decode()), allow_nan=False))
