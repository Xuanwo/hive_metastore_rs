# Thrift IDL

The checked-in IDL files are pinned copies from `apache/hive`.

## Hive 4.0.0 (public Catalog, Database and Table models)

`hive_metastore-4.0.0.thrift` is pinned from tag
`rel/release-4.0.0` (commit `98283b20ba8878c0ef4fdcebe5e9351984fad903`),
path `standalone-metastore/metastore-common/src/main/thrift/hive_metastore.thrift`.

- Upstream file SHA-256: `124e1c26bb6fe045a5545bfb39db2fd9409e0bab5ac87a88ba5b286c307ef264`
- Local file SHA-256: `e097e4629f3615f38c591ea31e2b391272b42ebbb27e45f547b556067c57e28b`

The local copy removes only the `fb303` include and the
`extends fb303.FacebookService` clause on `ThriftHiveMetastore`; everything else
is byte-for-byte upstream. The public models in `src/model/` cite this file so
field ids, optional fields, and Hive 4 additions can be checked against a fixed
reference instead of a moving branch.

## Hive 2.3 (wire fixtures)

`hms.thrift` is pinned from `apache/hive` branch `branch-2.3`, commit
`727fcf45bba92380d57ebd3db4251904df5a7842`, path
`metastore/if/hive_metastore.thrift`.

- Upstream file SHA-256: `ce5d947882d310efdc91d53279f061b3090cfc9fb7591aff9d35865be9e4a722`
- Local file SHA-256: `80f608707c8b0d6a2fe279b342cd75ab87a9294ca36e4c1e254bde321d654d6f`

The local copy removes the `fb303` include and the
`extends fb303.FacebookService` clause on `ThriftHiveMetastore`; everything else
is byte-for-byte upstream. The wire fixtures under `tests/fixtures/` cite this
version so their golden bytes stay tied to one release.

Golden fixtures were generated with the Apache Thrift compiler 0.19.0 and the
Apache Thrift Python runtime 0.19.0 under `tests/fixtures/`; see
`tests/fixtures/README.md` for the generator command and coverage.
