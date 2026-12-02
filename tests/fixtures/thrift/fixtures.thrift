namespace py hive_wire_fixtures

enum Kind {
  ALPHA = 1,
  BETA = 2,
  FUTURE = 99,
}

struct Inner {
  1: required string name,
  2: optional i32 value,
  3: optional bool flag,
  99: optional string future_inner,
}

struct FutureBranch {
  1: required string label,
}

union Choice {
  1: string text,
  2: i64 number,
  3: Inner inner,
  99: FutureBranch future,
}

struct Outer {
  1: required string id,
  2: optional Inner inner,
  3: optional list<Inner> inners,
  4: optional set<string> tags,
  5: optional map<string, Inner> by_name,
  6: optional Kind kind,
  7: optional map<i32, list<string>> numbers,
  8: optional binary payload,
  9: optional double ratio,
  10: optional i64 big,
  11: optional list<i32> ints,
  12: optional Choice choice,
  99: optional string future_outer,
  100: optional Inner future_inner_struct,
  101: optional map<i32, list<string>> future_map,
  102: optional Kind future_kind,
  103: optional list<Inner> future_inners,
}

exception FixtureError {
  1: required string message,
}

service FixtureService {
  Outer get_outer(1: string id) throws (1: FixtureError o1, 2: FixtureError o2)
  void drop_outer(1: string id) throws (1: FixtureError o1)
}
