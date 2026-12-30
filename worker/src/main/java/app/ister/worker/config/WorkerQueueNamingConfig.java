package app.ister.worker.config;

import app.ister.core.config.DirectoryQueueNames;
import lombok.RequiredArgsConstructor;
import org.springframework.context.annotation.Configuration;

import java.util.stream.Stream;

import static app.ister.core.MessageQueue.APP_ISTER_SERVER_GAME_FOUND;

/** Queue names of worker listeners that follow the directories of the node, for their {@code @RabbitListener}. */
@Configuration
@RequiredArgsConstructor
public class WorkerQueueNamingConfig {

    private final DirectoryQueueNames names;

    /** The global queue every worker shares, and those of the directories only this node can read. */
    public String[] getGameFoundQueues() {
        return Stream.concat(Stream.of(APP_ISTER_SERVER_GAME_FOUND), Stream.of(names.queues(APP_ISTER_SERVER_GAME_FOUND)))
                .toArray(String[]::new);
    }
}
