package app.ister.disk.diagnostics;

import org.springframework.http.HttpStatus;
import org.springframework.http.ProblemDetail;
import org.springframework.security.access.prepost.PreAuthorize;
import org.springframework.web.bind.annotation.ExceptionHandler;
import org.springframework.web.bind.annotation.GetMapping;
import org.springframework.web.bind.annotation.PostMapping;
import org.springframework.web.bind.annotation.RequestMapping;
import org.springframework.web.bind.annotation.RequestParam;
import org.springframework.web.bind.annotation.ResponseStatus;
import org.springframework.web.bind.annotation.RestController;

import java.util.NoSuchElementException;
import java.util.UUID;

/**
 * Admin diagnostics that need the scanners, which live in this module (as the admin upload does,
 * and for the same reason: {@code api} does not depend on {@code disk}).
 *
 * <p>Any node answers from the database; only the node that holds the directory's storage can
 * also look at the file itself. The answer says which node that is
 * ({@link PathDiagnosis#servingNodeUrl()}) and whether it was this one.
 */
@RestController
@RequestMapping("/admin/diagnostics")
@PreAuthorize("hasRole('admin')")
public class PathDiagnosticsController {

    private final PathDiagnosticsService service;
    private final MissingFilesCheck missingFilesCheck;

    public PathDiagnosticsController(PathDiagnosticsService service, MissingFilesCheck missingFilesCheck) {
        this.service = service;
        this.missingFilesCheck = missingFilesCheck;
    }

    /** Whether a check was started; false when one is running for the directory already. */
    public record Started(boolean started) {
    }

    /**
     * Starts the missing-files check of one library directory in the background; its outcome is
     * the directory's {@code MISSING_FILES} entry in the GraphQL query {@code maintenanceRuns}.
     * Must go to a node that holds the directory's storage (400 otherwise).
     */
    @PostMapping("/missing-files")
    @ResponseStatus(HttpStatus.ACCEPTED)
    public Started missingFiles(@RequestParam UUID directoryId) {
        return new Started(missingFilesCheck.start(directoryId));
    }

    /** Either {@code mediaFileId}, or {@code path} with an optional {@code directoryId}. */
    @GetMapping("/path")
    public PathDiagnosis path(@RequestParam(required = false) UUID directoryId,
                              @RequestParam(required = false) String path,
                              @RequestParam(required = false) UUID mediaFileId) {
        return mediaFileId != null ? service.diagnoseMediaFile(mediaFileId) : service.diagnose(directoryId, path);
    }

    @ExceptionHandler(IllegalArgumentException.class)
    @ResponseStatus(HttpStatus.BAD_REQUEST)
    public ProblemDetail badRequest(IllegalArgumentException ex) {
        return ProblemDetail.forStatusAndDetail(HttpStatus.BAD_REQUEST, ex.getMessage());
    }

    @ExceptionHandler(NoSuchElementException.class)
    @ResponseStatus(HttpStatus.NOT_FOUND)
    public ProblemDetail notFound(NoSuchElementException ex) {
        return ProblemDetail.forStatusAndDetail(HttpStatus.NOT_FOUND, ex.getMessage());
    }
}
