# Thrift IDL

Pinned from `apache/hive` branch `branch-2.3`, commit
`727fcf45bba92380d57ebd3db4251904df5a7842`, path
`metastore/if/hive_metastore.thrift`.

- Upstream file SHA-256: `ce5d947882d310efdc91d53279f061b3090cfc9fb7591aff9d35865be9e4a722`
- Local file SHA-256: `80f608707c8b0d6a2fe279b342cd75ab87a9294ca36e4c1e254bde321d654d6f`

The local copy removes the `fb303` include and the
`extends fb303.FacebookService` clause on `ThriftHiveMetastore`; everything else
is byte-for-byte upstream. The wire models and golden fixtures cite this version
so field ids can be checked against a fixed IDL instead of a moving branch.

Golden fixtures generated with the Apache Thrift compiler 0.19.0 and the
Apache Thrift Python runtime 0.19.0 live under `tests/fixtures/`; see
`tests/fixtures/README.md` for the generator command and coverage.
