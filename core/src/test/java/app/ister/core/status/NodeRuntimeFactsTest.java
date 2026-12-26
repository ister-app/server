package app.ister.core.status;

import app.ister.core.eventdata.NodeActivityStatusData.DbPoolFact;
import app.ister.core.utils.Jaffree;
import com.zaxxer.hikari.HikariDataSource;
import com.zaxxer.hikari.HikariPoolMXBean;
import org.junit.jupiter.api.Test;
import org.springframework.beans.factory.ObjectProvider;

import javax.sql.DataSource;

import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertNull;
import static org.mockito.Mockito.mock;
import static org.mockito.Mockito.when;

class NodeRuntimeFactsTest {

    @SuppressWarnings("unchecked")
    private final ObjectProvider<DataSource> provider = mock(ObjectProvider.class);
    private final Jaffree jaffree = mock(Jaffree.class);
    private final NodeRuntimeFacts facts = new NodeRuntimeFacts(provider, jaffree, "6.2.1-SNAPSHOT");

    @Test
    void thePeakBetweenTwoReportsIsKeptAndThenReset() {
        HikariDataSource dataSource = mock(HikariDataSource.class);
        HikariPoolMXBean pool = mock(HikariPoolMXBean.class);
        when(provider.getIfAvailable()).thenReturn(dataSource);
        when(dataSource.getHikariPoolMXBean()).thenReturn(pool);
        when(dataSource.getMaximumPoolSize()).thenReturn(20);

        when(pool.getActiveConnections()).thenReturn(20);
        when(pool.getThreadsAwaitingConnection()).thenReturn(7);
        facts.samplePool();
        when(pool.getActiveConnections()).thenReturn(3);
        when(pool.getIdleConnections()).thenReturn(17);
        when(pool.getThreadsAwaitingConnection()).thenReturn(0);

        DbPoolFact first = facts.takeDbPool();
        assertEquals(20, first.getMax());
        assertEquals(3, first.getActive());
        assertEquals(17, first.getIdle());
        assertEquals(0, first.getWaiting());
        assertEquals(20, first.getPeakActive());
        assertEquals(7, first.getPeakWaiting());

        DbPoolFact second = facts.takeDbPool();
        assertEquals(3, second.getPeakActive(), "the peak starts over after a report");
        assertEquals(0, second.getPeakWaiting());
    }

    @Test
    void withoutAHikariPoolThereIsNoPoolFact() {
        DataSource notHikari = mock(DataSource.class);
        when(provider.getIfAvailable()).thenReturn(notHikari);
        facts.samplePool();
        assertNull(facts.takeDbPool());

        HikariDataSource notStarted = mock(HikariDataSource.class);
        when(provider.getIfAvailable()).thenReturn(notStarted);
        assertNull(facts.takeDbPool(), "Hikari builds its pool lazily");
    }

    @Test
    void versionAndFfmpegComeThroughAndAFailingProbeIsMinusOne() {
        when(jaffree.ffmpegMajorVersion()).thenReturn(9);
        assertEquals("6.2.1-SNAPSHOT", facts.version());
        assertEquals(9, facts.ffmpegMajorVersion());

        when(jaffree.ffmpegMajorVersion()).thenThrow(new IllegalStateException("no binary"));
        assertEquals(-1, facts.ffmpegMajorVersion());
    }
}
