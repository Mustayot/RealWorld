"""Disposable #116 transaction-domain experiment; no production save access.

Run with Python 3.11+. Each child is terminated at an explicit durable cut.
Count WAL bytes, not inferred filesystem writes. Never operate on user paths.
"""

import hashlib
import json
import multiprocessing
from pathlib import Path
import sqlite3
from tempfile import TemporaryDirectory

CUTS = ("reserved", "started", "captured", "world", "mind", "pause",
        "checkpoint", "fork-copy", "published")
TABLES = ("calls", "events", "private_records", "control", "coord", "checkpoint")


def digest(text):
    return hashlib.sha256(text.encode()).hexdigest()


def initialize(db, tables):
    db.execute("pragma journal_mode=wal")
    db.execute("pragma synchronous=full")
    db.execute("pragma wal_autocheckpoint=0")
    for table in tables:
        db.execute(f"create table {table}(id integer primary key, value text not null)")
    db.execute("create table fence (epoch integer primary key)")
    db.execute("insert into fence values(1)")
    db.commit()
    db.execute("pragma wal_checkpoint(truncate)")


def append(db, table, value, epoch=1):
    if not db.in_transaction:
        db.execute("begin immediate")
    if db.execute("select epoch from fence").fetchone() != (epoch,):
        raise ValueError("stale writer")
    db.execute(f"insert into {table} values(1,?)", (value,))


def worker(path, coupled, channel):
    host = sqlite3.connect(path / "host")
    world = host if coupled else sqlite3.connect(path / "world")
    initialize(host, TABLES if coupled else [t for t in TABLES if t != "events"])
    if not coupled:
        initialize(world, ["events"])

    def boundary(name):
        channel.send(name)
        channel.recv()

    append(host, "calls", "reservation-1")
    host.commit()
    boundary("reserved")
    host.execute("update calls set value='started'")
    host.commit()
    boundary("started")
    assert not host.in_transaction and not world.in_transaction
    response = "synthetic response"
    host.execute("update calls set value=?", (digest(response),))
    append(host, "coord", "reserved-at-origin:1")
    host.commit()
    boundary("captured")
    event = digest("origin:1:" + digest(response))
    append(world, "events", event)
    if not coupled:
        world.commit()
    boundary("world")
    append(host, "private_records", digest("actor:" + event))
    host.execute("update coord set value=?", (event,))
    host.commit()
    boundary("mind")
    append(host, "control", "paused")
    host.commit()
    boundary("pause")
    append(host, "checkpoint", event)
    host.commit()
    boundary("checkpoint")
    # The staging copy is not an activation or transfer permit.
    with sqlite3.connect(path / "staged") as dest:
        world.backup(dest)
    boundary("fork-copy")
    (path / "staged").rename(path / "child")
    boundary("published")


def inspect(path, coupled):
    # Cold reader: no recovery writes, no producer verdict, no role inference.
    def reader(name):
        return sqlite3.connect((path / name).as_uri() + "?mode=ro", uri=True)

    host = reader("host")
    world = host if coupled else reader("world")
    reads = []

    def one(table):
        db = world if table == "events" else host
        rows = db.execute(f"select id,value from {table}").fetchall()
        reads.append(table)
        if rows and (len(rows) != 1 or rows[0][0] != 1):
            raise ValueError("duplicate")
        return rows[0][1] if rows else None

    try:
        call, event, mind, control, coord, checkpoint = map(one, TABLES)
        expected = digest("origin:1:" + digest("synthetic response"))
        if call not in ("reservation-1", "started", digest("synthetic response")):
            raise ValueError("tampered capture")
        if event and (call != digest("synthetic response") or event != expected):
            raise ValueError("unbound event")
        if mind and (not event or mind != digest("actor:" + event) or coord != event):
            raise ValueError("wrong private head")
        if coupled and bool(event) != bool(mind):
            raise ValueError("split transaction")
        if control and (not mind or control != "paused"):
            raise ValueError("invalid pause")
        if checkpoint and (not control or checkpoint != event):
            raise ValueError("stale checkpoint")
        if not mind and coord != ("reserved-at-origin:1" if call == digest("synthetic response") else None):
            raise ValueError("missing coordination")
        state = ("checkpoint" if checkpoint else "stale-cursor" if control else
                 "settled" if mind else "world-ahead" if event else
                 "captured" if coord else "delivery-unknown" if call == "started" else "reserved")
        return state, len(reads), len({id(host), id(world)})
    finally:
        host.close()
        if not coupled:
            world.close()


def negative_controls(path, coupled):
    host = sqlite3.connect(path / "host")
    for sql in ["update checkpoint set value='wrong'",
                "update private_records set value='tampered'",
                "insert into calls values(2,'duplicate')"]:
        host.execute(sql)
        host.commit()
        try:
            inspect(path, coupled)
        except ValueError:
            pass
        else:
            raise AssertionError(sql)
        if sql.startswith("insert"):
            host.execute("delete from calls where id=2")
        else:
            table = sql.split()[1]
            event = digest("origin:1:" + digest("synthetic response"))
            original = event if table == "checkpoint" else digest("actor:" + event)
            host.execute(f"update {table} set value=?", (original,))
        host.commit()
    host.execute("update fence set epoch=2")
    host.commit()
    try:
        append(host, "events" if coupled else "calls", "stale")
    except ValueError:
        host.rollback()
    else:
        raise AssertionError("stale writer")
    host.close()


def probe(coupled, cut):
    with TemporaryDirectory() as root:
        path = Path(root)
        ctx = multiprocessing.get_context("spawn")
        parent, child = ctx.Pipe()
        process = ctx.Process(target=worker, args=(path, coupled, child))
        process.start()
        try:
            for name in CUTS:
                if not parent.poll(15) or parent.recv() != name:
                    raise RuntimeError("worker did not reach cut")
                if name == cut:
                    break
                parent.send(True)
        finally:
            process.kill()
            process.join(10)
            assert process.exitcode not in (0, None)
        written = sum(f.stat().st_size for f in path.glob("*-wal"))
        first = inspect(path, coupled)
        assert inspect(path, coupled) == first
        assert (path / "child").exists() == (cut == "published")
        if cut == "published":
            negative_controls(path, coupled)
            inspect(path, coupled)
            # A staged snapshot must contain the exact world head. An
            # unavailable host file must never authorize a replacement writer.
            child_db = sqlite3.connect((path / "child").as_uri() + "?mode=ro", uri=True)
            expected = digest("origin:1:" + digest("synthetic response"))
            assert child_db.execute("select value from events").fetchall() == [(expected,)]
            child_db.close()
            (path / "host").rename(path / "unavailable")
            try:
                inspect(path, coupled)
            except sqlite3.OperationalError:
                pass
            else:
                raise AssertionError("host loss did not stop joint verification")
            if not coupled:
                world = sqlite3.connect((path / "world").as_uri() + "?mode=ro", uri=True)
                assert world.execute("select value from events").fetchall() == [(expected,)]
                world.close()
            else:
                assert not (path / "world").exists()
        return [*first, written]


if __name__ == "__main__":
    for single in [False, True]:
        result = {cut: probe(single, cut) for cut in CUTS}
        assert result["world"][0] == ("captured" if single else "world-ahead")
        print(json.dumps({"one_file": single, "cuts": result}, sort_keys=True))
