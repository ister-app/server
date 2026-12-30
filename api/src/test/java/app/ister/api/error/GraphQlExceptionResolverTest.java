package app.ister.api.error;

import graphql.GraphQLError;
import graphql.schema.DataFetchingEnvironment;
import org.junit.jupiter.api.Test;
import org.junit.jupiter.params.ParameterizedTest;
import org.junit.jupiter.params.provider.MethodSource;
import org.mockito.Answers;
import org.springframework.beans.TypeMismatchException;
import org.springframework.core.convert.ConverterNotFoundException;
import org.springframework.core.convert.TypeDescriptor;
import org.springframework.graphql.execution.ErrorType;
import org.springframework.validation.BindException;

import java.util.NoSuchElementException;
import java.util.UUID;
import java.util.stream.Stream;

import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertNull;
import static org.mockito.Mockito.mock;

class GraphQlExceptionResolverTest {

    private final GraphQlExceptionResolver subject = new GraphQlExceptionResolver();
    private final DataFetchingEnvironment env = mock(DataFetchingEnvironment.class, Answers.RETURNS_DEEP_STUBS);

    static Stream<Exception> argumentsOfTheWrongKind() {
        return Stream.of(new BindException(new Object(), "id"),
                new TypeMismatchException("not-an-id", UUID.class),
                new ConverterNotFoundException(TypeDescriptor.valueOf(String.class), TypeDescriptor.valueOf(UUID.class)));
    }

    @ParameterizedTest
    @MethodSource("argumentsOfTheWrongKind")
    void anArgumentOfTheWrongKindIsABadRequest(Exception failure) {
        GraphQLError error = subject.resolveToSingleError(failure, env);

        assertEquals(ErrorType.BAD_REQUEST, error.getErrorType());
        assertEquals("Invalid argument", error.getMessage());
    }

    @Test
    void anIllegalArgumentSaysWhy() {
        GraphQLError error = subject.resolveToSingleError(new IllegalArgumentException("why"), env);

        assertEquals(ErrorType.BAD_REQUEST, error.getErrorType());
        assertEquals("why", error.getMessage());
    }

    @Test
    void whatIsNotThereIsNotFound() {
        assertEquals(ErrorType.NOT_FOUND, subject.resolveToSingleError(new NoSuchElementException(), env).getErrorType());
    }

    @Test
    void theRestIsLeftToTheFramework() {
        assertNull(subject.resolveToSingleError(new IllegalStateException(), env));
    }
}
