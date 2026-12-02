import java.util.ArrayList;
import java.util.Arrays;
import java.util.HashMap;
import java.util.List;
import java.util.Map;

import org.apache.hadoop.hive.conf.HiveConf;
import org.apache.hadoop.hive.metastore.HiveMetaStoreClient;
import org.apache.hadoop.hive.metastore.api.Database;
import org.apache.hadoop.hive.metastore.api.FieldSchema;
import org.apache.hadoop.hive.metastore.api.Order;
import org.apache.hadoop.hive.metastore.api.Partition;
import org.apache.hadoop.hive.metastore.api.PrincipalType;
import org.apache.hadoop.hive.metastore.api.SerDeInfo;
import org.apache.hadoop.hive.metastore.api.StorageDescriptor;
import org.apache.hadoop.hive.metastore.api.Table;

/**
 * Cross-client fixture writer and verifier for the Rust L3 behavior suite.
 *
 * Usage: HmsCrossClient <uri> ready|write|verify|create_partition <database> <table>
 */
public final class HmsCrossClient {
  private HmsCrossClient() {}

  public static void main(String[] args) throws Exception {
    if (args.length != 4) {
      throw new IllegalArgumentException(
          "usage: HmsCrossClient <uri> ready|write|verify|create_partition <database> <table>");
    }
    String uri = args[0];
    String operation = args[1];
    String database = args[2];
    String table = args[3];

    HiveConf conf = new HiveConf();
    // Use string keys: Hive 3.x and Hive 4.x disagree on some ConfVars names
    // (for example METASTOREURIS versus METASTORE_URIS).
    conf.set("hive.metastore.uris", uri);
    conf.setBoolean("hive.metastore.use.thrift.sasl", false);

    HiveMetaStoreClient client = new HiveMetaStoreClient(conf);
    try {
      if ("ready".equals(operation)) {
        client.getAllDatabases();
        System.out.println("READY_OK");
      } else if ("write".equals(operation)) {
        write(client, database, table);
      } else if ("verify".equals(operation)) {
        verify(client, database, table);
      } else if ("create_partition".equals(operation)) {
        createPartition(client, database, table);
      } else {
        throw new IllegalArgumentException("unknown operation " + operation);
      }
    } finally {
      client.close();
    }
  }

  private static void write(HiveMetaStoreClient client, String database, String table)
      throws Exception {
    Database db = new Database();
    db.setName(database);
    db.setDescription("java database description");
    db.setLocationUri("file:/tmp/hive_metastore_rs/" + database);
    db.setOwnerName("java-owner");
    db.setOwnerType(PrincipalType.USER);
    db.putToParameters("java.db.param", "db-value");
    client.createDatabase(db);

    Table tbl = new Table();
    tbl.setDbName(database);
    tbl.setTableName(table);
    tbl.setOwner("java-owner");
    tbl.setCreateTime(now());
    tbl.setLastAccessTime(0);
    tbl.setRetention(1234);

    StorageDescriptor sd = new StorageDescriptor();
    FieldSchema extra = new FieldSchema();
    extra.setName("extra");
    extra.setType("string");
    sd.setCols(
        Arrays.asList(
            new FieldSchema("id", "bigint", "id comment"),
            new FieldSchema("data", "string", "data comment"),
            extra));
    sd.setLocation("file:/tmp/hive_metastore_rs/" + database + "/" + table);
    sd.setInputFormat("org.apache.hadoop.mapred.TextInputFormat");
    sd.setOutputFormat("org.apache.hadoop.hive.ql.io.HiveIgnoreKeyTextOutputFormat");
    sd.setCompressed(false);
    sd.setNumBuckets(4);
    SerDeInfo serde = new SerDeInfo();
    serde.setName("java-serde");
    serde.setSerializationLib("org.apache.hadoop.hive.serde2.lazy.LazySimpleSerDe");
    serde.putToParameters("field.delim", "\u0001");
    sd.setSerdeInfo(serde);
    sd.setBucketCols(Arrays.asList("id"));
    sd.setSortCols(Arrays.asList(new Order("id", 1)));
    sd.putToParameters("java.sd.param", "sd-value");
    tbl.setSd(sd);

    tbl.setPartitionKeys(Arrays.asList(new FieldSchema("dt", "string", "partition")));
    Map<String, String> parameters = new HashMap<String, String>();
    parameters.put("java.table.param", "table-value");
    parameters.put("EXTERNAL", "TRUE");
    tbl.setParameters(parameters);
    tbl.setTableType("EXTERNAL_TABLE");
    tbl.setTemporary(false);
    tbl.setRewriteEnabled(false);

    client.createTable(tbl);
    System.out.println("WRITE_OK");
  }

  /**
   * Creates one deterministic partition for an existing Rust-created table.
   *
   * The behavior tests need a real partition before they can exercise the
   * partition column-statistics RPCs. The Rust client's partition API is owned
   * by a separate change, so this fixture keeps the statistics tests
   * independent of it. The printed partition name is used by the Rust caller.
   */
  private static void createPartition(
      HiveMetaStoreClient client, String database, String table) throws Exception {
    Table tbl = client.getTable(database, table);
    if (tbl.getPartitionKeys() == null || tbl.getPartitionKeys().isEmpty()) {
      throw new IllegalStateException("table is not partitioned: " + database + "." + table);
    }

    String nonce = "p" + Long.toHexString(System.nanoTime());
    List<String> values = new ArrayList<String>();
    StringBuilder name = new StringBuilder();
    for (int i = 0; i < tbl.getPartitionKeys().size(); i++) {
      String value = nonce + "_" + i;
      values.add(value);
      if (i > 0) {
        name.append('/');
      }
      name.append(tbl.getPartitionKeys().get(i).getName()).append('=').append(value);
    }

    Partition partition = new Partition();
    partition.setDbName(database);
    partition.setTableName(table);
    partition.setValues(values);
    partition.setCreateTime(now());
    partition.setLastAccessTime(0);
    StorageDescriptor sd = new StorageDescriptor(tbl.getSd());
    sd.setLocation(tbl.getSd().getLocation() + "/" + name);
    partition.setSd(sd);
    Map<String, String> parameters = new HashMap<String, String>();
    parameters.put("java.partition.param", "partition-value");
    partition.setParameters(parameters);

    client.add_partition(partition);
    System.out.println("PARTITION_OK " + name);
  }

  private static void verify(HiveMetaStoreClient client, String database, String table)
      throws Exception {
    Database db = client.getDatabase(database);
    equal("database name", database, db.getName());
    equal("database description", "java database description", db.getDescription());
    equal(
        "database location",
        "file:/tmp/hive_metastore_rs/" + database,
        db.getLocationUri());
    equal("database owner", "java-owner", db.getOwnerName());
    equal("database owner type", PrincipalType.USER, db.getOwnerType());
    equal("java database parameter", "db-value", db.getParameters().get("java.db.param"));
    equal("rust database parameter", "mutated", db.getParameters().get("rust.db.param"));

    Table tbl = client.getTable(database, table);
    equal("table name", table, tbl.getTableName());
    equal("table database", database, tbl.getDbName());
    equal("table owner", "java-owner", tbl.getOwner());
    equal("table retention", 1234, tbl.getRetention());
    equal("table type", "EXTERNAL_TABLE", tbl.getTableType());
    equal("view original text presence", false, tbl.isSetViewOriginalText());
    equal("view expanded text presence", false, tbl.isSetViewExpandedText());
    equal("table comment", "table-value", tbl.getParameters().get("java.table.param"));
    equal("rust table parameter", "mutated", tbl.getParameters().get("rust.table.param"));
    equal("external marker", "TRUE", tbl.getParameters().get("EXTERNAL"));

    StorageDescriptor sd = tbl.getSd();
    equal("sd location", "file:/tmp/hive_metastore_rs/" + database + "/" + table, sd.getLocation());
    equal(
        "sd input format",
        "org.apache.hadoop.mapred.TextInputFormat",
        sd.getInputFormat());
    equal(
        "sd output format",
        "org.apache.hadoop.hive.ql.io.HiveIgnoreKeyTextOutputFormat",
        sd.getOutputFormat());
    equal("sd compressed", false, sd.isCompressed());
    equal("sd buckets", 4, sd.getNumBuckets());
    equal("sd bucket columns", Arrays.asList("id"), sd.getBucketCols());
    equal("sd sort columns", 1, sd.getSortCols().size());
    equal("sd sort column", "id", sd.getSortCols().get(0).getCol());
    equal("sd sort order", 1, sd.getSortCols().get(0).getOrder());
    equal("sd parameter", "sd-value", sd.getParameters().get("java.sd.param"));
    equal("serde name", "java-serde", sd.getSerdeInfo().getName());
    equal(
        "serde library",
        "org.apache.hadoop.hive.serde2.lazy.LazySimpleSerDe",
        sd.getSerdeInfo().getSerializationLib());
    equal(
        "serde delimiter",
        "\u0001",
        sd.getSerdeInfo().getParameters().get("field.delim"));

    equal("sd columns", 3, sd.getCols().size());
    equal("sd column name", "id", sd.getCols().get(0).getName());
    equal("sd column type", "bigint", sd.getCols().get(0).getType());
    equal("sd column comment", "id comment", sd.getCols().get(0).getComment());
    equal("sd column comment presence", true, sd.getCols().get(0).isSetComment());
    equal("extra column name", "extra", sd.getCols().get(2).getName());
    equal("extra column type", "string", sd.getCols().get(2).getType());
    equal("extra column comment presence", false, sd.getCols().get(2).isSetComment());
    equal("partition keys", 1, tbl.getPartitionKeys().size());
    equal("partition key", "dt", tbl.getPartitionKeys().get(0).getName());
    equal("partition key type", "string", tbl.getPartitionKeys().get(0).getType());
    equal("temporary flag", false, tbl.isTemporary());
    equal("rewrite enabled", false, tbl.isRewriteEnabled());

    System.out.println("VERIFY_OK");
  }

  private static int now() {
    return (int) (System.currentTimeMillis() / 1000L);
  }

  private static void equal(String what, Object expected, Object actual) {
    if (expected == null ? actual != null : !expected.equals(actual)) {
      throw new IllegalStateException(
          what + ": expected " + expected + ", got " + actual);
    }
  }
}
