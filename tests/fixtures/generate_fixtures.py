#!/usr/bin/env python3
"""Generate golden wire fixtures with the Apache Thrift Python runtime.

This script is a development tool, not part of the crate build. The generated
binary fixtures are checked in so `cargo test` never needs a Thrift compiler.

Requirements:
  * Apache Thrift compiler 0.19 (the pinned HMS 2.3 toolchain)
  * Apache Thrift Python runtime 0.19

Run from anywhere:
  THRIFT_COMPILER=/path/to/thrift python3 tests/fixtures/generate_fixtures.py
"""

from __future__ import annotations

import os
import shutil
import struct
import subprocess
import sys
import tempfile
from pathlib import Path

from thrift.Thrift import TApplicationException, TMessageType, TType
from thrift.protocol.TBinaryProtocol import TBinaryProtocol
from thrift.transport.TTransport import TMemoryBuffer

ROOT = Path(__file__).resolve().parents[2]
FIXTURE_IDL = ROOT / "tests" / "fixtures" / "thrift" / "fixtures.thrift"
HMS_IDL = ROOT / "thrift_idl" / "hms.thrift"
OUT = ROOT / "tests" / "fixtures" / "wire"


def compile_idl(thrift: str, out_dir: Path, idl: Path) -> None:
    subprocess.run(
        [thrift, "--gen", "py", "-out", str(out_dir), str(idl)],
        check=True,
        stdout=subprocess.DEVNULL,
    )


def write_message(protocol: TBinaryProtocol, name: str, kind: int, seqid: int, body) -> None:
    protocol.writeMessageBegin(name, kind, seqid)
    body.write(protocol)
    protocol.writeMessageEnd()


def fixture_bytes(protocol: TBinaryProtocol) -> bytes:
    return bytes(protocol.trans.getvalue())


def main() -> None:
    thrift = os.environ.get("THRIFT_COMPILER", "thrift")
    OUT.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(prefix="hive-wire-fixtures-") as tmp:
        tmp_path = Path(tmp)
        fixtures_out = tmp_path / "fixtures"
        hms_out = tmp_path / "hms"
        fixtures_out.mkdir()
        hms_out.mkdir()
        compile_idl(thrift, fixtures_out, FIXTURE_IDL)
        compile_idl(thrift, hms_out, HMS_IDL)
        sys.path.insert(0, str(fixtures_out))
        sys.path.insert(0, str(hms_out))

        import hive_wire_fixtures.ttypes as fx
        from hive_wire_fixtures.FixtureService import (
            drop_outer_result,
            get_outer_args,
            get_outer_result,
        )
        import hms.ttypes as hms

        inner = fx.Inner(name="inner", value=7, flag=False, future_inner="inner-future")
        future_branch = fx.FutureBranch(label="future-branch")
        choice = fx.Choice(future=future_branch)
        outer = fx.Outer(
            id="outer-1",
            inner=inner,
            inners=[
                fx.Inner(name="list-inner", value=1, future_inner="list-future"),
                fx.Inner(name="list-inner-2", flag=True),
            ],
            tags={"tag-a"},
            by_name={
                "a": fx.Inner(name="map-inner-a", value=10),
                "b": fx.Inner(name="map-inner-b", future_inner="map-future"),
            },
            kind=fx.Kind.FUTURE,
            numbers={1: ["one"], 2: ["two", "second"]},
            payload=b"\x00\x01\xfe\xff",
            ratio=1.5,
            big=1 << 40,
            ints=[3, -1, 4],
            choice=choice,
            future_outer="outer-future",
            future_inner_struct=fx.Inner(name="future-inner", value=99),
            future_map={9: ["nine"]},
            future_kind=fx.Kind.FUTURE,
            future_inners=[fx.Inner(name="future-list", future_inner="nested")],
        )

        def write(name: str, protocol: TBinaryProtocol) -> None:
            data = fixture_bytes(protocol)
            (OUT / name).write_bytes(data)
            print(f"{name}: {len(data)} bytes")

        # A complete struct with nested unknown fields, containers, an unknown
        # enum value, and an unknown union branch.
        transport = TMemoryBuffer()
        protocol = TBinaryProtocol(transport)
        outer.write(protocol)
        write("outer.bin", protocol)

        # The same model with a known union branch that itself contains a nested
        # unknown field.
        outer_known_choice = fx.Outer(
            id="outer-2",
            choice=fx.Choice(
                inner=fx.Inner(name="union-inner", future_inner="union-future")
            ),
        )
        transport = TMemoryBuffer()
        protocol = TBinaryProtocol(transport)
        outer_known_choice.write(protocol)
        write("outer_known_choice.bin", protocol)

        # A bare unknown union branch.
        transport = TMemoryBuffer()
        protocol = TBinaryProtocol(transport)
        fx.Choice(future=future_branch).write(protocol)
        write("choice_unknown.bin", protocol)

        # Duplicate known field id: last value wins.
        transport = TMemoryBuffer()
        protocol = TBinaryProtocol(transport)
        protocol.writeStructBegin("Outer")
        for value in ("first", "second"):
            protocol.writeFieldBegin("id", TType.STRING, 1)
            protocol.writeString(value)
        protocol.writeFieldStop()
        protocol.writeStructEnd()
        write("duplicate_known.bin", protocol)

        # Duplicate unknown field id: last value wins.
        transport = TMemoryBuffer()
        protocol = TBinaryProtocol(transport)
        protocol.writeStructBegin("Outer")
        protocol.writeFieldBegin("id", TType.STRING, 1)
        protocol.writeString("outer")
        for value in ("first", "second"):
            protocol.writeFieldBegin("future_outer", TType.STRING, 99)
            protocol.writeString(value)
        protocol.writeFieldStop()
        protocol.writeStructEnd()
        write("duplicate_unknown.bin", protocol)

        # A known field id with the wrong wire type is retained as unknown.
        transport = TMemoryBuffer()
        protocol = TBinaryProtocol(transport)
        protocol.writeStructBegin("Outer")
        protocol.writeFieldBegin("id", TType.STRING, 1)
        protocol.writeString("outer")
        protocol.writeFieldBegin("inner", TType.I32, 2)
        protocol.writeI32(42)
        protocol.writeFieldStop()
        protocol.writeStructEnd()
        write("type_mismatch.bin", protocol)

        # A real HMS 2.3 Database. `privileges` (field 5) contains the nested
        # map/list/struct shape that our test model leaves unknown.
        grant = hms.PrivilegeGrantInfo(
            privilege="SELECT",
            createTime=123,
            grantor="admin",
            grantorType=hms.PrincipalType.USER,
            grantOption=True,
        )
        privileges = hms.PrincipalPrivilegeSet(
            userPrivileges={"alice": [grant]},
            groupPrivileges={},
            rolePrivileges={},
        )
        database = hms.Database(
            name="db",
            description="fixture database",
            locationUri="hdfs:///warehouse/db",
            parameters={"owner": "alice"},
            privileges=privileges,
            ownerName="alice",
            ownerType=hms.PrincipalType.ROLE,
            catalogName="hive",
        )
        transport = TMemoryBuffer()
        protocol = TBinaryProtocol(transport)
        database.write(protocol)
        write("database.bin", protocol)

        # RPC envelopes.
        transport = TMemoryBuffer()
        protocol = TBinaryProtocol(transport)
        write_message(protocol, "get_outer", TMessageType.CALL, 7, get_outer_args(id="outer-1"))
        write("call.bin", protocol)

        transport = TMemoryBuffer()
        protocol = TBinaryProtocol(transport)
        write_message(protocol, "get_outer", TMessageType.REPLY, 7, get_outer_result(success=outer))
        write("reply.bin", protocol)

        transport = TMemoryBuffer()
        protocol = TBinaryProtocol(transport)
        write_message(
            protocol,
            "get_outer",
            TMessageType.REPLY,
            7,
            get_outer_result(o1=fx.Inner(name="missing")),
        )
        write("reply_declared.bin", protocol)

        transport = TMemoryBuffer()
        protocol = TBinaryProtocol(transport)
        write_message(protocol, "get_outer", TMessageType.REPLY, 7, get_outer_result())
        write("reply_missing.bin", protocol)

        transport = TMemoryBuffer()
        protocol = TBinaryProtocol(transport)
        write_message(protocol, "drop_outer", TMessageType.REPLY, 8, drop_outer_result())
        write("reply_void.bin", protocol)

        transport = TMemoryBuffer()
        protocol = TBinaryProtocol(transport)
        exception = TApplicationException(
            TApplicationException.UNKNOWN_METHOD, "Unknown function get_outer"
        )
        write_message(protocol, "get_outer", TMessageType.EXCEPTION, 7, exception)
        write("exception_unknown_method.bin", protocol)

        # Legacy unversioned CALL.
        transport = TMemoryBuffer()
        protocol = TBinaryProtocol(transport, strictRead=False, strictWrite=False)
        write_message(protocol, "get_outer", TMessageType.CALL, 7, get_outer_args(id="outer-1"))
        write("call_legacy.bin", protocol)

        # A versioned header with an unsupported version number.
        transport = TMemoryBuffer()
        protocol = TBinaryProtocol(transport)
        protocol.trans.write(struct.pack(">I", 0x80020001))
        protocol.writeString("get_outer")
        protocol.writeI32(7)
        get_outer_args(id="outer-1").write(protocol)
        write("call_bad_version.bin", protocol)

        # A REPLY where a CALL is expected.
        transport = TMemoryBuffer()
        protocol = TBinaryProtocol(transport)
        write_message(protocol, "get_outer", TMessageType.REPLY, 7, get_outer_args(id="outer-1"))
        write("call_wrong_type.bin", protocol)

        # A truncated CALL used for premature-EOF tests.
        transport = TMemoryBuffer()
        protocol = TBinaryProtocol(transport)
        write_message(protocol, "get_outer", TMessageType.CALL, 7, get_outer_args(id="outer-1"))
        data = fixture_bytes(protocol)
        (OUT / "call_truncated.bin").write_bytes(data[:-3])
        print(f"call_truncated.bin: {len(data) - 3} bytes")

    # Keep generated Python out of the repository.
    shutil.rmtree(tmp_path, ignore_errors=True)


if __name__ == "__main__":
    main()
