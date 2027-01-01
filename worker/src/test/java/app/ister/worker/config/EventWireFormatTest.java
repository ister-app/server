package app.ister.worker.config;

import app.ister.core.eventdata.MessageData;
import org.junit.jupiter.api.Test;
import org.springframework.amqp.core.Message;
import org.springframework.amqp.core.MessageProperties;
import org.springframework.amqp.support.converter.MessageConverter;
import org.springframework.beans.factory.config.BeanDefinition;
import org.springframework.context.annotation.ClassPathScanningCandidateComponentProvider;
import org.springframework.core.type.filter.RegexPatternTypeFilter;
import tools.jackson.databind.JsonNode;
import tools.jackson.databind.ObjectMapper;
import tools.jackson.databind.SerializationFeature;
import tools.jackson.databind.json.JsonMapper;
import tools.jackson.databind.node.ObjectNode;

import java.io.IOException;
import java.lang.reflect.Field;
import java.lang.reflect.Modifier;
import java.lang.reflect.ParameterizedType;
import java.lang.reflect.Type;
import java.nio.charset.StandardCharsets;
import java.nio.file.Files;
import java.nio.file.Path;
import java.time.Instant;
import java.util.ArrayList;
import java.util.List;
import java.util.Set;
import java.util.TreeSet;
import java.util.UUID;
import java.util.regex.Pattern;
import java.util.stream.Stream;

import static org.assertj.core.api.Assertions.assertThat;

/**
 * What goes over RabbitMQ, byte for byte: every class in {@code app.ister.core.eventdata} as the
 * real message converter writes it, against {@code contract/golden/wire/}. Another node, of
 * whatever implementation, reads and writes exactly this, so a difference here is a change of
 * the interface between nodes: an older node in a rolling upgrade gets it too.
 *
 * <p>{@code CONTRACT_WRITE_GOLDEN=1 ./gradlew :worker:test --tests '*EventWireFormatTest'}
 * writes the files anew. Read the difference.
 */
class EventWireFormatTest {

    private static final String PACKAGE = "app.ister.core.eventdata";
    private static final Path GOLDEN = Path.of("..", "contract", "golden", "wire");
    private static final Instant INSTANT = Instant.parse("2026-01-02T03:04:05.678Z");

    private final MessageConverter converter = new QueueConfig().converter();
    private final ObjectMapper mapper = JsonMapper.builder()
            .enable(SerializationFeature.INDENT_OUTPUT)
            .enable(SerializationFeature.ORDER_MAP_ENTRIES_BY_KEYS)
            .build();

    @Test
    void everyMessageIsWrittenAsTheGoldenFileSays() throws Exception {
        boolean write = "1".equals(System.getenv("CONTRACT_WRITE_GOLDEN"));
        Set<String> expectedFiles = new TreeSet<>();
        List<String> differences = new ArrayList<>();

        for (Class<?> type : messageTypes()) {
            String fileName = type.getSimpleName() + ".json";
            expectedFiles.add(fileName);
            String actual = describe(type);
            Path file = GOLDEN.resolve(fileName);
            if (write) {
                Files.createDirectories(GOLDEN);
                Files.writeString(file, actual);
            } else if (!Files.exists(file) || !Files.readString(file).equals(actual)) {
                differences.add(fileName);
            }
        }

        assertThat(expectedFiles).as("the classes in " + PACKAGE).hasSizeGreaterThan(40);
        assertThat(differences).as("messages that differ from contract/golden/wire").isEmpty();
        assertThat(goldenFiles()).as("a golden file without a message class").isEqualTo(expectedFiles);
    }

    /** A message a node of today sends must still be read: unknown fields are not an error. */
    @Test
    void anUnknownFieldIsIgnored() throws Exception {
        for (Class<?> type : messageTypes()) {
            Message message = converter.toMessage(filled(type, type.getSimpleName()), new MessageProperties());
            ObjectNode body = (ObjectNode) mapper.readTree(message.getBody());
            body.put("aFieldOfALaterVersion", 1);
            Message later = new Message(mapper.writeValueAsBytes(body), message.getMessageProperties());

            assertThat(converter.fromMessage(later)).as(type.getSimpleName()).isInstanceOf(type);
        }
    }

    private String describe(Class<?> type) throws Exception {
        Message filled = converter.toMessage(filled(type, type.getSimpleName()), new MessageProperties());
        Message empty = converter.toMessage(type.getDeclaredConstructor().newInstance(), new MessageProperties());

        ObjectNode root = mapper.createObjectNode();
        ObjectNode properties = root.putObject("properties");
        properties.put("contentType", filled.getMessageProperties().getContentType());
        properties.put("contentEncoding", filled.getMessageProperties().getContentEncoding());
        ObjectNode headers = properties.putObject("headers");
        new TreeSet<>(filled.getMessageProperties().getHeaders().keySet()).forEach(name ->
                headers.put(name, String.valueOf(filled.getMessageProperties().getHeaders().get(name))));
        root.set("filled", body(filled));
        root.set("empty", body(empty));
        return mapper.writeValueAsString(root) + "\n";
    }

    private JsonNode body(Message message) {
        return mapper.readTree(new String(message.getBody(), StandardCharsets.UTF_8));
    }

    private static List<Class<?>> messageTypes() throws ClassNotFoundException {
        ClassPathScanningCandidateComponentProvider scanner = new ClassPathScanningCandidateComponentProvider(false);
        scanner.addIncludeFilter(new RegexPatternTypeFilter(Pattern.compile(Pattern.quote(PACKAGE) + "\\.[A-Za-z0-9]+")));
        List<Class<?>> types = new ArrayList<>();
        for (BeanDefinition definition : scanner.findCandidateComponents(PACKAGE)) {
            Class<?> type = Class.forName(definition.getBeanClassName());
            if (!Modifier.isAbstract(type.getModifiers()) && !type.isEnum() && !type.isInterface()) {
                types.add(type);
            }
        }
        types.sort((a, b) -> a.getSimpleName().compareTo(b.getSimpleName()));
        return types;
    }

    private static Set<String> goldenFiles() throws IOException {
        if (!Files.isDirectory(GOLDEN)) {
            return Set.of();
        }
        try (Stream<Path> files = Files.list(GOLDEN)) {
            return new TreeSet<>(files.map(file -> file.getFileName().toString()).toList());
        }
    }

    /** An instance with every field set to a value that follows from the field's name and type. */
    private static Object filled(Class<?> type, String path) throws ReflectiveOperationException {
        Object instance = type.getDeclaredConstructor().newInstance();
        for (Class<?> current = type; current != Object.class; current = current.getSuperclass()) {
            for (Field field : current.getDeclaredFields()) {
                if (Modifier.isStatic(field.getModifiers()) || field.isSynthetic()) {
                    continue;
                }
                field.setAccessible(true);
                field.set(instance, value(field.getGenericType(), path + "." + field.getName(), field.getName()));
            }
        }
        if (instance instanceof MessageData && MessageData.class != type) {
            // The handler refuses a message whose type is not its own, so the real value matters.
            eventTypeOf(type).ifPresent(eventType -> setEventType((MessageData) instance, eventType));
        }
        return instance;
    }

    private static void setEventType(MessageData data, app.ister.core.enums.EventType eventType) {
        data.setEventType(eventType);
    }

    private static java.util.Optional<app.ister.core.enums.EventType> eventTypeOf(Class<?> type) {
        String queue = "app.ister.server." + type.getSimpleName().replaceAll("Data$", "");
        return Stream.of(app.ister.core.enums.EventType.values())
                .filter(event -> app.ister.core.MessageQueue.baseName(event).filter(queue::equals).isPresent())
                .findFirst();
    }

    private static Object value(Type type, String path, String name) throws ReflectiveOperationException {
        if (type instanceof ParameterizedType parameterized && parameterized.getRawType() == List.class) {
            return List.of(value(parameterized.getActualTypeArguments()[0], path + "[0]", name));
        }
        Class<?> raw = (Class<?>) type;
        if (raw == String.class) {
            return name;
        } else if (raw == UUID.class) {
            return UUID.nameUUIDFromBytes(name.getBytes(StandardCharsets.UTF_8));
        } else if (raw == int.class || raw == Integer.class) {
            return 7;
        } else if (raw == long.class || raw == Long.class) {
            return 7_000_000_000L;
        } else if (raw == boolean.class || raw == Boolean.class) {
            return true;
        } else if (raw == double.class || raw == Double.class) {
            return 1.5;
        } else if (raw == Instant.class) {
            return INSTANT;
        } else if (raw.isEnum()) {
            return raw.getEnumConstants()[0];
        } else if (raw.getName().startsWith("app.ister.")) {
            return filled(raw, path);
        }
        throw new IllegalStateException("No sample value for " + path + " of type " + raw.getName()
                + ": teach EventWireFormatTest about it");
    }
}
