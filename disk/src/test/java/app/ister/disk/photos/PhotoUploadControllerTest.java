package app.ister.disk.photos;

import app.ister.core.config.PhotoProperties;
import app.ister.core.entity.StreamTokenEntity;
import app.ister.core.entity.UserEntity;
import app.ister.core.enums.PhotoUploadStatus;
import app.ister.core.service.StreamTokenService;
import app.ister.core.service.UserService;
import app.ister.disk.photos.PhotoUploadController.CheckRequest;
import app.ister.disk.photos.PhotoUploadController.Config;
import app.ister.disk.photos.PhotoUploadController.TokenRequest;
import app.ister.disk.photos.PhotoUploadController.TokenResponse;
import app.ister.disk.photos.PhotoUploadController.VerifyRequest;
import app.ister.disk.photos.PhotoUploadService.CreateRequest;
import app.ister.disk.photos.PhotoUploadService.DeviceItem;
import app.ister.disk.photos.PhotoUploadService.UploadState;
import app.ister.disk.upload.UploadException;
import org.assertj.core.api.ThrowableAssert.ThrowingCallable;
import org.junit.jupiter.api.BeforeEach;
import org.junit.jupiter.api.Test;
import org.junit.jupiter.api.extension.ExtendWith;
import org.mockito.Mock;
import org.mockito.junit.jupiter.MockitoExtension;
import org.springframework.http.HttpStatus;
import org.springframework.http.ProblemDetail;
import org.springframework.http.ResponseEntity;
import org.springframework.mock.web.MockHttpServletRequest;
import org.springframework.security.access.prepost.PreAuthorize;
import org.springframework.security.authentication.UsernamePasswordAuthenticationToken;
import org.springframework.security.core.Authentication;
import org.springframework.util.unit.DataSize;
import org.springframework.web.bind.annotation.GetMapping;
import org.springframework.web.bind.annotation.PostMapping;

import java.io.IOException;
import java.lang.reflect.Method;
import java.lang.reflect.Modifier;
import java.time.Duration;
import java.time.Instant;
import java.util.Arrays;
import java.util.List;
import java.util.Optional;
import java.util.UUID;

import static org.assertj.core.api.Assertions.assertThat;
import static org.assertj.core.api.Assertions.assertThatThrownBy;
import static org.mockito.ArgumentMatchers.any;
import static org.mockito.ArgumentMatchers.anyLong;
import static org.mockito.ArgumentMatchers.eq;
import static org.mockito.Mockito.inOrder;
import static org.mockito.Mockito.never;
import static org.mockito.Mockito.verify;
import static org.mockito.Mockito.verifyNoInteractions;
import static org.mockito.Mockito.when;

@ExtendWith(MockitoExtension.class)
class PhotoUploadControllerTest {

    private final PhotoProperties properties = new PhotoProperties();
    @Mock
    private PhotoUploadService uploadService;
    @Mock
    private UserService userService;
    @Mock
    private StreamTokenService streamTokenService;
    /** A login: any Authentication that is not the stream-token filter's. */
    @Mock
    private Authentication login;

    private PhotoUploadController subject;
    private UserEntity user;
    private final UUID uploadId = UUID.randomUUID();

    @BeforeEach
    void setUp() {
        subject = new PhotoUploadController(uploadService, userService, streamTokenService, properties);
        user = UserEntity.builder().name("Anna").build();
        user.setId(UUID.randomUUID());
    }

    private void signedIn() {
        when(userService.getOrCreateUser(login)).thenReturn(user);
    }

    private UploadState state(long received, long size) {
        return new UploadState(uploadId, PhotoUploadStatus.ACTIVE, received, size, 8, null, false);
    }

    private static MockHttpServletRequest requestWithBody(String content) {
        MockHttpServletRequest request = new MockHttpServletRequest();
        request.setContent(content.getBytes());
        return request;
    }

    private static void assertStatus(ThrowingCallable call, HttpStatus expected) {
        assertThatThrownBy(call).isInstanceOfSatisfying(UploadException.class,
                e -> assertThat(e.status()).isEqualTo(expected));
    }

    @Test
    void configNamesTheNodeUploadsGoTo() {
        properties.setUploadMaxBytes(DataSize.ofMegabytes(50));
        when(uploadService.uploadNodeUrl()).thenReturn(Optional.of("https://node-b"));
        when(uploadService.chunkSize()).thenReturn(8L);

        assertThat(subject.config()).isEqualTo(new Config(true, "https://node-b", 8, 50L * 1024 * 1024));
    }

    @Test
    void configSaysUnavailableWithoutAPhotoLibrary() {
        when(uploadService.uploadNodeUrl()).thenReturn(Optional.empty());

        Config config = subject.config();

        assertThat(config.available()).isFalse();
        assertThat(config.nodeUrl()).isNull();
    }

    @Test
    void aBackupTokenIsIssuedToASignedInUserForOneDevice() {
        signedIn();
        properties.setBackupTokenTtl(Duration.ofDays(90));
        StreamTokenEntity token = StreamTokenEntity.builder().token(UUID.randomUUID())
                .expiresAt(Instant.parse("2027-01-01T00:00:00Z")).backup(true).build();
        when(streamTokenService.createBackupToken(user, "phone-1", Duration.ofDays(90))).thenReturn(token);

        TokenResponse response = subject.token(new TokenRequest("  phone-1 "), login);

        assertThat(response.token()).isEqualTo(token.getToken().toString());
        assertThat(response.expiresAt()).isEqualTo(Instant.parse("2027-01-01T00:00:00Z"));
    }

    @Test
    void aBackupTokenCannotRenewItself() {
        // what the stream-token filter authenticates a ?token= request with
        Authentication viaToken = new UsernamePasswordAuthenticationToken("anna", null, List.of());

        assertStatus(() -> subject.token(new TokenRequest("phone-1"), viaToken), HttpStatus.FORBIDDEN);

        verifyNoInteractions(streamTokenService);
    }

    @Test
    void aDeviceIdIsRequiredAndBounded() {
        assertStatus(() -> subject.token(new TokenRequest(null), login), HttpStatus.BAD_REQUEST);
        assertStatus(() -> subject.token(new TokenRequest("  "), login), HttpStatus.BAD_REQUEST);
        assertStatus(() -> subject.token(new TokenRequest("x".repeat(65)), login), HttpStatus.BAD_REQUEST);
        assertStatus(() -> subject.verify(new VerifyRequest("", List.of("a")), login), HttpStatus.BAD_REQUEST);

        verifyNoInteractions(streamTokenService, uploadService);
    }

    @Test
    void checkPassesTheItemsOnAndKeepsTheBackupTokenAlive() {
        signedIn();
        properties.setBackupTokenTtl(Duration.ofDays(90));
        List<DeviceItem> items = List.of(new DeviceItem("asset-1", "hash"));
        when(uploadService.check(user, "phone-1", items)).thenReturn(List.of("asset-1"));
        MockHttpServletRequest http = new MockHttpServletRequest();
        http.setParameter("token", "the-backup-token");

        assertThat(subject.check(new CheckRequest("phone-1", items), login, http).done()).containsExactly("asset-1");

        verify(streamTokenService).extendBackupToken("the-backup-token", Duration.ofDays(90));
    }

    @Test
    void checkWithALoginTouchesNoTokenAndTakesAMissingListAsEmpty() {
        signedIn();
        when(uploadService.check(user, "phone-1", List.of())).thenReturn(List.of());
        MockHttpServletRequest http = new MockHttpServletRequest();
        http.setParameter("token", " ");

        assertThat(subject.check(new CheckRequest("phone-1", null), login, http).done()).isEmpty();

        verifyNoInteractions(streamTokenService);
    }

    @Test
    void verifyNamesWhatIsSafeToDeleteFromTheDevice() {
        signedIn();
        when(uploadService.verify(user, "phone-1", List.of("a", "b"))).thenReturn(List.of("b"));
        when(uploadService.verify(user, "phone-1", List.of())).thenReturn(List.of());

        assertThat(subject.verify(new VerifyRequest("phone-1", List.of("a", "b")), login).safe()).containsExactly("b");
        assertThat(subject.verify(new VerifyRequest("phone-1", null), login).safe()).isEmpty();
    }

    @Test
    void createStartsAnUploadForTheCaller() {
        signedIn();
        CreateRequest request = new CreateRequest("a.jpg", 10, "hash", null, "phone-1", "asset-1", null);
        when(uploadService.create(user, request)).thenReturn(state(0, 10));
        MockHttpServletRequest http = new MockHttpServletRequest();
        http.setParameter("token", "the-backup-token");

        assertThat(subject.create(request, login, http)).isEqualTo(state(0, 10));

        verify(streamTokenService).extendBackupToken("the-backup-token", properties.getBackupTokenTtl());
    }

    @Test
    void stateCompleteAndAbortGoToTheCallersUpload() {
        signedIn();
        when(uploadService.state(user, uploadId)).thenReturn(state(4, 10));
        when(uploadService.complete(user, uploadId)).thenReturn(state(10, 10));

        assertThat(subject.state(uploadId, login)).isEqualTo(state(4, 10));
        assertThat(subject.complete(uploadId, login)).isEqualTo(state(10, 10));
        ResponseEntity<Void> aborted = subject.abort(uploadId, login);

        assertThat(aborted.getStatusCode()).isEqualTo(HttpStatus.NO_CONTENT);
        verify(uploadService).abort(user, uploadId);
    }

    @Test
    void aChunkIsTheRawBodyWithItsContentLength() throws IOException {
        signedIn();
        MockHttpServletRequest http = requestWithBody("12345678");
        when(uploadService.chunk(eq(user), eq(uploadId), eq(16L), any(), eq(8L))).thenAnswer(call -> {
            assertThat(call.<java.io.InputStream>getArgument(3).readAllBytes()).isEqualTo("12345678".getBytes());
            return state(24, 100);
        });

        assertThat(subject.chunk(uploadId, 16, login, http)).isEqualTo(state(24, 100));
    }

    @Test
    void aChunkWithoutContentLengthAnswers411() {
        signedIn();
        // no body set: the servlet request reports -1
        MockHttpServletRequest http = new MockHttpServletRequest();

        assertStatus(() -> subject.chunk(uploadId, 0, login, http), HttpStatus.LENGTH_REQUIRED);

        verifyNoInteractions(uploadService);
    }

    @Test
    void contentSendsTheWholeFileAndCompletes() throws IOException {
        signedIn();
        MockHttpServletRequest http = requestWithBody("0123456789");
        when(uploadService.state(user, uploadId)).thenReturn(state(0, 10));
        when(uploadService.complete(user, uploadId)).thenReturn(state(10, 10));

        assertThat(subject.content(uploadId, login, http)).isEqualTo(state(10, 10));

        var order = inOrder(uploadService);
        order.verify(uploadService).chunk(eq(user), eq(uploadId), eq(0L), any(), eq(10L));
        order.verify(uploadService).complete(user, uploadId);
    }

    @Test
    void contentOfAPartlySentUploadAnswers409WithTheStateToContinueFrom() {
        signedIn();
        when(uploadService.state(user, uploadId)).thenReturn(state(4, 10));

        assertThatThrownBy(() -> subject.content(uploadId, login, requestWithBody("0123456789")))
                .isInstanceOfSatisfying(UploadException.class, e -> {
                    assertThat(e.status()).isEqualTo(HttpStatus.CONFLICT);
                    assertThat(e.body()).isEqualTo(state(4, 10));
                });

        verify(uploadService, never()).chunk(any(), any(), anyLong(), any(), anyLong());
        verify(uploadService, never()).complete(any(), any());
    }

    @Test
    void contentOfAFullySentUploadOnlyCompletes() throws IOException {
        signedIn();
        when(uploadService.state(user, uploadId)).thenReturn(state(10, 10));
        when(uploadService.complete(user, uploadId)).thenReturn(state(10, 10));

        // a retried background transfer whose first attempt got all bytes across
        subject.content(uploadId, login, requestWithBody("0123456789"));

        verify(uploadService, never()).chunk(any(), any(), anyLong(), any(), anyLong());
        verify(uploadService).complete(user, uploadId);
    }

    @Test
    void anUploadExceptionBecomesItsStatusWithTheRecoveryBodyOrAProblemDetail() {
        ResponseEntity<Object> resync = subject.handleUploadException(
                new UploadException(HttpStatus.CONFLICT, "Chunk does not continue the upload", state(4, 10)));
        ResponseEntity<Object> plain = subject.handleUploadException(
                new UploadException(HttpStatus.INSUFFICIENT_STORAGE, "Not enough free space"));

        assertThat(resync.getStatusCode()).isEqualTo(HttpStatus.CONFLICT);
        assertThat(resync.getBody()).isEqualTo(state(4, 10));
        assertThat(plain.getStatusCode()).isEqualTo(HttpStatus.INSUFFICIENT_STORAGE);
        assertThat(plain.getBody()).isInstanceOfSatisfying(ProblemDetail.class, problem -> {
            assertThat(problem.getStatus()).isEqualTo(507);
            assertThat(problem.getDetail()).isEqualTo("Not enough free space");
        });
    }

    @Test
    void everyEndpointNeedsTheUserRoleAndIsGetOrPostOnly() {
        PreAuthorize guard = PhotoUploadController.class.getAnnotation(PreAuthorize.class);
        assertThat(guard).isNotNull();
        assertThat(guard.value()).isEqualTo("hasRole('user')");

        // The web player is cross-origin and CORS allows nothing but GET and POST.
        Method[] endpoints = Arrays.stream(PhotoUploadController.class.getDeclaredMethods())
                .filter(m -> Modifier.isPublic(m.getModifiers()) && !m.getName().equals("handleUploadException"))
                .toArray(Method[]::new);
        assertThat(endpoints).hasSize(10).allSatisfy(m ->
                assertThat(m.isAnnotationPresent(GetMapping.class) || m.isAnnotationPresent(PostMapping.class))
                        .as(m.getName()).isTrue());
    }
}
