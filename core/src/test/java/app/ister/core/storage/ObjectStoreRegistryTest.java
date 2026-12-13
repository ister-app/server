package app.ister.core.storage;

import app.ister.core.config.S3Properties;
import app.ister.core.entity.DirectoryEntity;
import app.ister.core.entity.MediaFileEntity;
import app.ister.core.enums.StorageKind;
import org.junit.jupiter.api.AfterEach;
import org.junit.jupiter.api.Test;

import static org.assertj.core.api.Assertions.assertThat;
import static org.assertj.core.api.Assertions.assertThatThrownBy;

/** The registry's bookkeeping; the clients are built but never talk to anything. */
class ObjectStoreRegistryTest {

    private ObjectStoreRegistry registry;

    @AfterEach
    void close() {
        if (registry != null) {
            registry.close();
        }
    }

    private static S3Properties.Connection connection(String name, String bucket) {
        S3Properties.Connection connection = new S3Properties.Connection();
        connection.setName(name);
        connection.setBucket(bucket);
        connection.setEndpoint("http://127.0.0.1:1");
        connection.setAccessKey("key");
        connection.setSecretKey("secret");
        return connection;
    }

    private static S3Properties properties(S3Properties.Connection... connections) {
        S3Properties properties = new S3Properties();
        properties.getConnections().addAll(java.util.List.of(connections));
        return properties;
    }

    private static DirectoryEntity s3Directory(String name, String connection) {
        return DirectoryEntity.builder().name(name).path("s3://media/library").storageKind(StorageKind.S3)
                .s3Connection(connection).build();
    }

    @Test
    void aNodeWithoutS3ConfigHasAnEmptyRegistry() {
        registry = new ObjectStoreRegistry(new S3Properties());

        assertThat(registry.isEmpty()).isTrue();
        assertThat(registry.byConnection("garage")).isEmpty();
        assertThat(registry.forUri("s3://media/a.mkv")).isEmpty();
    }

    @Test
    void everyConnectionGetsItsOwnStoreBoundToItsBucket() {
        S3Properties.Connection aws = connection("aws", "backups");
        aws.setEndpoint(null);
        aws.setRegion("eu-west-1");
        registry = new ObjectStoreRegistry(properties(connection("garage", "media"), aws));

        assertThat(registry.isEmpty()).isFalse();
        assertThat(registry.byConnection("garage")).hasValueSatisfying(store -> assertThat(store.bucket()).isEqualTo("media"));
        assertThat(registry.byConnection("aws")).hasValueSatisfying(store -> assertThat(store.bucket()).isEqualTo("backups"));
        assertThat(registry.byConnection("garage").orElseThrow()).isNotSameAs(registry.byConnection("aws").orElseThrow());
        assertThat(registry.byConnection("unknown")).isEmpty();
    }

    @Test
    void aConnectionNeedsANameAndABucket() {
        var noName = properties(connection(null, "media"));
        var blankName = properties(connection(" ", "media"));
        var noBucket = properties(connection("garage", null));
        var emptyBucket = properties(connection("garage", ""));
        assertThatThrownBy(() -> new ObjectStoreRegistry(noName))
                .isInstanceOf(IllegalStateException.class).hasMessageContaining("name is required");
        assertThatThrownBy(() -> new ObjectStoreRegistry(blankName))
                .isInstanceOf(IllegalStateException.class).hasMessageContaining("name is required");
        assertThatThrownBy(() -> new ObjectStoreRegistry(noBucket))
                .isInstanceOf(IllegalStateException.class).hasMessageContaining("[garage].bucket is required");
        assertThatThrownBy(() -> new ObjectStoreRegistry(emptyBucket))
                .isInstanceOf(IllegalStateException.class).hasMessageContaining("[garage].bucket is required");
    }

    @Test
    void twoConnectionsCannotShareAName() {
        S3Properties duplicate = properties(connection("garage", "media"), connection("garage", "other"));

        assertThatThrownBy(() -> new ObjectStoreRegistry(duplicate))
                .isInstanceOf(IllegalStateException.class).hasMessage("Duplicate S3 connection name garage");
    }

    @Test
    void aDirectoryResolvesToTheStoreOfItsConnection() {
        registry = new ObjectStoreRegistry(properties(connection("garage", "media"), connection("second", "other")));
        DirectoryEntity directory = s3Directory("shows-s3", "second");
        MediaFileEntity mediaFile = MediaFileEntity.builder().directoryEntity(directory)
                .path("s3://other/shows/Show (2019)/s01e01.mkv").build();

        assertThat(registry.forDirectory(directory)).isSameAs(registry.byConnection("second").orElseThrow());
        assertThat(registry.forEntity(mediaFile)).isSameAs(registry.byConnection("second").orElseThrow());
        assertThat(ObjectStoreRegistry.keyOf(mediaFile)).isEqualTo("shows/Show (2019)/s01e01.mkv");
    }

    @Test
    void aLocalDirectoryHasNoObjectStore() {
        registry = new ObjectStoreRegistry(properties(connection("garage", "media")));
        DirectoryEntity local = DirectoryEntity.builder().name("movies").path("/mnt/movies").build();

        assertThatThrownBy(() -> registry.forDirectory(local))
                .isInstanceOf(IllegalArgumentException.class).hasMessage("Directory movies is not an S3 directory");
    }

    @Test
    void aDirectoryWhoseConnectionThisNodeDoesNotConfigureSaysWhichOneIsMissing() {
        registry = new ObjectStoreRegistry(properties(connection("garage", "media")));
        DirectoryEntity directory = s3Directory("shows-s3", "offsite");

        assertThatThrownBy(() -> registry.forDirectory(directory))
                .isInstanceOf(IllegalStateException.class)
                .hasMessageContaining("shows-s3").hasMessageContaining("'offsite'")
                .hasMessageContaining("app.ister.s3.connections");
    }

    @Test
    void aUriResolvesOnItsBucket() {
        registry = new ObjectStoreRegistry(properties(connection("garage", "media"), connection("second", "other")));

        assertThat(registry.forUri("s3://other/cache/subs/1.srt")).containsSame(registry.byConnection("second").orElseThrow());
        assertThat(registry.forUri("s3://media")).containsSame(registry.byConnection("garage").orElseThrow());
        assertThat(registry.forUri("s3://unknown-bucket/a.srt")).isEmpty();
        // a local path, or nothing at all, is simply not served from a bucket
        assertThat(registry.forUri("/mnt/cache/subs/1.srt")).isEmpty();
        assertThat(registry.forUri(null)).isEmpty();
    }
}
