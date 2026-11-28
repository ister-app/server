package app.ister.disk.photos;

import app.ister.core.config.PhotoProperties;
import app.ister.core.entity.StreamTokenEntity;
import app.ister.core.entity.UserEntity;
import app.ister.core.service.StreamTokenService;
import app.ister.core.service.UserService;
import app.ister.disk.photos.PhotoUploadService.CreateRequest;
import app.ister.disk.photos.PhotoUploadService.DeviceItem;
import app.ister.disk.photos.PhotoUploadService.UploadState;
import app.ister.disk.upload.UploadException;
import jakarta.servlet.http.HttpServletRequest;
import lombok.RequiredArgsConstructor;
import org.springframework.http.HttpStatus;
import org.springframework.http.ProblemDetail;
import org.springframework.http.ResponseEntity;
import org.springframework.security.access.prepost.PreAuthorize;
import org.springframework.security.core.Authentication;
import org.springframework.security.authentication.UsernamePasswordAuthenticationToken;
import org.springframework.web.bind.annotation.ExceptionHandler;
import org.springframework.web.bind.annotation.GetMapping;
import org.springframework.web.bind.annotation.PathVariable;
import org.springframework.web.bind.annotation.PostMapping;
import org.springframework.web.bind.annotation.RequestBody;
import org.springframework.web.bind.annotation.RequestMapping;
import org.springframework.web.bind.annotation.RequestParam;
import org.springframework.web.bind.annotation.RestController;

import java.io.IOException;
import java.time.Instant;
import java.util.List;
import java.util.UUID;

/**
 * Photo uploads by ordinary users: REST next to the admin upload, for the same reasons (binary
 * bodies, and it must run on the node that holds the directory). GET and POST only — the web
 * player is cross-origin and CORS allows nothing else.
 *
 * <p>Two ways to authenticate. The app in the foreground uses the login's bearer token. A phone's
 * background backup cannot: a JWT lives minutes and an upload queued by the OS may run hours
 * later, so the app first asks for a <em>backup token</em> ({@code POST /photo-upload/token}) and
 * sends that as {@code ?token=}. Such a token is tied to one device, opens these endpoints and
 * nothing else, and dies with the device or a year without use.
 */
@RestController
@RequestMapping("/photo-upload")
@PreAuthorize("hasRole('user')")
@RequiredArgsConstructor
public class PhotoUploadController {

    private final PhotoUploadService uploadService;
    private final UserService userService;
    private final StreamTokenService streamTokenService;
    private final PhotoProperties properties;

    public record Config(boolean available, String nodeUrl, long chunkSize, long maxBytes) {
    }

    public record TokenRequest(String deviceId) {
    }

    public record TokenResponse(String token, Instant expiresAt) {
    }

    public record CheckRequest(String deviceId, List<DeviceItem> items) {
    }

    public record CheckResponse(List<String> done) {
    }

    public record VerifyRequest(String deviceId, List<String> deviceAssetIds) {
    }

    public record VerifyResponse(List<String> safe) {
    }

    /** Whether this server takes photo uploads, and which node to send them to. */
    @GetMapping("/config")
    public Config config() {
        var nodeUrl = uploadService.uploadNodeUrl();
        return new Config(nodeUrl.isPresent(), nodeUrl.orElse(null), uploadService.chunkSize(),
                properties.getUploadMaxBytes().toBytes());
    }

    /** Hands out this device's backup token. Only with a real login: a backup token cannot renew itself. */
    @PostMapping("/token")
    public TokenResponse token(@RequestBody TokenRequest request, Authentication authentication) {
        // The stream-token filter authenticates with a UsernamePasswordAuthenticationToken; a login is a JWT.
        if (authentication instanceof UsernamePasswordAuthenticationToken) {
            throw new UploadException(HttpStatus.FORBIDDEN, "A backup token is issued to a signed-in user only");
        }
        String deviceId = requireDeviceId(request.deviceId());
        StreamTokenEntity token = streamTokenService.createBackupToken(
                userService.getOrCreateUser(authentication), deviceId, properties.getBackupTokenTtl());
        return new TokenResponse(token.getToken().toString(), token.getExpiresAt());
    }

    @PostMapping("/check")
    public CheckResponse check(@RequestBody CheckRequest request, Authentication authentication, HttpServletRequest http) {
        touchToken(http);
        return new CheckResponse(uploadService.check(user(authentication), requireDeviceId(request.deviceId()),
                request.items() == null ? List.of() : request.items()));
    }

    @PostMapping("/verify")
    public VerifyResponse verify(@RequestBody VerifyRequest request, Authentication authentication) {
        return new VerifyResponse(uploadService.verify(user(authentication), requireDeviceId(request.deviceId()),
                request.deviceAssetIds() == null ? List.of() : request.deviceAssetIds()));
    }

    @PostMapping("/files")
    public UploadState create(@RequestBody CreateRequest request, Authentication authentication, HttpServletRequest http) {
        touchToken(http);
        return uploadService.create(user(authentication), request);
    }

    @GetMapping("/files/{uploadId}")
    public UploadState state(@PathVariable UUID uploadId, Authentication authentication) {
        return uploadService.state(user(authentication), uploadId);
    }

    /** One chunk as the raw body; {@code Content-Length} is required, as for the admin upload. */
    @PostMapping("/files/{uploadId}/chunk")
    public UploadState chunk(@PathVariable UUID uploadId, @RequestParam long offset, Authentication authentication,
                             HttpServletRequest request) throws IOException {
        return uploadService.chunk(user(authentication), uploadId, offset, request.getInputStream(), contentLength(request));
    }

    /**
     * The whole file as one raw body, then complete — for a phone's background transfer, which
     * the OS runs as a single request from a file and cannot split or follow up on.
     */
    @PostMapping("/files/{uploadId}/content")
    public UploadState content(@PathVariable UUID uploadId, Authentication authentication,
                               HttpServletRequest request) throws IOException {
        UserEntity user = user(authentication);
        UploadState state = uploadService.state(user, uploadId);
        if (state.receivedBytes() < state.size()) {
            // A retried background transfer starts over from byte 0: restart the staging with it.
            if (state.receivedBytes() > 0) {
                throw new UploadException(HttpStatus.CONFLICT, "Upload is partly there; continue with chunks", state);
            }
            uploadService.chunk(user, uploadId, 0, request.getInputStream(), contentLength(request));
        }
        return uploadService.complete(user, uploadId);
    }

    @PostMapping("/files/{uploadId}/complete")
    public UploadState complete(@PathVariable UUID uploadId, Authentication authentication) {
        return uploadService.complete(user(authentication), uploadId);
    }

    @PostMapping("/files/{uploadId}/abort")
    public ResponseEntity<Void> abort(@PathVariable UUID uploadId, Authentication authentication) {
        uploadService.abort(user(authentication), uploadId);
        return ResponseEntity.noContent().build();
    }

    @ExceptionHandler(UploadException.class)
    public ResponseEntity<Object> handleUploadException(UploadException ex) {
        return ResponseEntity.status(ex.status())
                .body(ex.body() != null ? ex.body() : ProblemDetail.forStatusAndDetail(ex.status(), ex.getMessage()));
    }

    private UserEntity user(Authentication authentication) {
        return userService.getOrCreateUser(authentication);
    }

    /** A backup token in use stays alive; one nobody uses expires on its own. */
    private void touchToken(HttpServletRequest request) {
        String token = request.getParameter("token");
        if (token != null && !token.isBlank()) {
            streamTokenService.extendBackupToken(token, properties.getBackupTokenTtl());
        }
    }

    private static long contentLength(HttpServletRequest request) {
        long length = request.getContentLengthLong();
        if (length < 0) {
            throw new UploadException(HttpStatus.LENGTH_REQUIRED, "Content-Length is required");
        }
        return length;
    }

    private static String requireDeviceId(String deviceId) {
        if (deviceId == null || deviceId.isBlank() || deviceId.length() > 64) {
            throw new UploadException(HttpStatus.BAD_REQUEST, "deviceId is required");
        }
        return deviceId.strip();
    }
}
