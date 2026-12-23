package app.ister.core.status;

import app.ister.core.eventdata.NodeActivityStatusData.DbPoolFact;
import app.ister.core.utils.Jaffree;
import com.zaxxer.hikari.HikariDataSource;
import com.zaxxer.hikari.HikariPoolMXBean;
import lombok.extern.slf4j.Slf4j;
import org.springframework.beans.factory.ObjectProvider;
import org.springframework.beans.factory.annotation.Value;
import org.springframework.stereotype.Component;

import javax.sql.DataSource;

/**
 * What a node reports about its own process next to host and disks: the build it runs, its
 * FFmpeg, and how busy its database connection pool is. The pool is sampled on every heartbeat
 * tick, not only when the facts are rebuilt, and the highest values in between are reported
 * with them: the pool is typically exhausted for seconds, between two rebuilds.
 */
@Slf4j
@Component
public class NodeRuntimeFacts {

    private final ObjectProvider<DataSource> dataSource;
    private final Jaffree jaffree;
    private final String version;

    private int peakActive;
    private int peakWaiting;

    public NodeRuntimeFacts(ObjectProvider<DataSource> dataSource, Jaffree jaffree,
                            @Value("${git.build.version:?.?.?-development}") String version) {
        this.dataSource = dataSource;
        this.jaffree = jaffree;
        this.version = version;
    }

    public String version() {
        return version;
    }

    /** -1 when the binary is missing or does not report a release; see {@link Jaffree#ffmpegMajorVersion()}. */
    public Integer ffmpegMajorVersion() {
        try {
            return jaffree.ffmpegMajorVersion();
        } catch (RuntimeException e) {
            log.debug("Could not determine the FFmpeg version", e);
            return -1;
        }
    }

    /** Remembers the pool's highest load since the last {@link #takeDbPool()}. */
    public synchronized void samplePool() {
        HikariPoolMXBean pool = pool();
        if (pool != null) {
            peakActive = Math.max(peakActive, pool.getActiveConnections());
            peakWaiting = Math.max(peakWaiting, pool.getThreadsAwaitingConnection());
        }
    }

    /** The pool now, with the peaks since the previous call; null without a Hikari pool (yet). */
    public synchronized DbPoolFact takeDbPool() {
        HikariPoolMXBean pool = pool();
        if (pool == null || !(dataSource.getIfAvailable() instanceof HikariDataSource hikari)) {
            return null;
        }
        samplePool();
        DbPoolFact fact = new DbPoolFact(hikari.getMaximumPoolSize(), pool.getActiveConnections(),
                pool.getIdleConnections(), pool.getThreadsAwaitingConnection(), peakActive, peakWaiting);
        peakActive = 0;
        peakWaiting = 0;
        return fact;
    }

    /** Null until the pool handed out its first connection: Hikari builds it lazily. */
    private HikariPoolMXBean pool() {
        try {
            return dataSource.getIfAvailable() instanceof HikariDataSource hikari ? hikari.getHikariPoolMXBean() : null;
        } catch (RuntimeException e) {
            return null;
        }
    }
}
