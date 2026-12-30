package app.ister.core.config;

import app.ister.core.entity.LibraryEntity;
import app.ister.core.service.LibraryAccessService;
import app.ister.core.service.MediaLibraryResolver;
import app.ister.core.service.PhotoAccessService;
import org.junit.jupiter.api.AfterEach;
import org.junit.jupiter.api.BeforeEach;
import org.junit.jupiter.api.Test;
import org.junit.jupiter.api.extension.ExtendWith;
import org.junit.jupiter.params.ParameterizedTest;
import org.junit.jupiter.params.provider.ValueSource;
import org.mockito.Mock;
import org.mockito.junit.jupiter.MockitoExtension;
import org.springframework.mock.web.MockFilterChain;
import org.springframework.mock.web.MockHttpServletRequest;
import org.springframework.mock.web.MockHttpServletResponse;
import org.springframework.security.authentication.TestingAuthenticationToken;
import org.springframework.security.core.context.SecurityContextHolder;

import java.util.Optional;
import java.util.UUID;

import static org.junit.jupiter.api.Assertions.assertEquals;
import static org.junit.jupiter.api.Assertions.assertNotNull;
import static org.junit.jupiter.api.Assertions.assertNull;
import static org.mockito.ArgumentMatchers.any;
import static org.mockito.ArgumentMatchers.eq;
import static org.mockito.Mockito.verifyNoInteractions;
import static org.mockito.Mockito.when;

@ExtendWith(MockitoExtension.class)
class MediaAccessEnforcementFilterTest {

    @Mock
    private MediaLibraryResolver mediaLibraryResolver;
    @Mock
    private LibraryAccessService libraryAccessService;
    @Mock
    private PhotoAccessService photoAccessService;

    private final UUID mediaFileId = UUID.randomUUID();
    private final LibraryEntity library = LibraryEntity.builder().build();
    private final MockHttpServletResponse response = new MockHttpServletResponse();
    private final MockFilterChain chain = new MockFilterChain();
    private MediaAccessEnforcementFilter subject;

    @BeforeEach
    void setUp() {
        subject = new MediaAccessEnforcementFilter(mediaLibraryResolver, libraryAccessService, photoAccessService, "/api");
    }

    @AfterEach
    void logOut() {
        SecurityContextHolder.clearContext();
    }

    @ParameterizedTest
    @ValueSource(strings = {"/api/hls/%s/master.m3u8", "/api/epub/%s/resource/a", "/api/comic/%s/file", "/api/mediaFile/%s/download"})
    void aMediaFileOfAClosedLibraryDoesNotExist(String path) throws Exception {
        when(photoAccessService.canViewMediaFile(eq(mediaFileId), any())).thenReturn(Optional.empty());
        when(mediaLibraryResolver.ofMediaFileId(mediaFileId)).thenReturn(Optional.of(library));
        when(libraryAccessService.canAccess(eq(library), any())).thenReturn(false);

        callAs("ROLE_user", path);

        assertEquals(404, response.getStatus());
        assertNull(chain.getRequest());
    }

    /** Whoever is no node is judged, also without the role of a user. */
    @Test
    void aTokenWithoutARoleIsNoWayAround() throws Exception {
        when(photoAccessService.canViewMediaFile(eq(mediaFileId), any())).thenReturn(Optional.of(false));

        callAs("ROLE_something", "/api/hls/%s/master.m3u8");

        assertEquals(404, response.getStatus());
        assertNull(chain.getRequest());
    }

    @Test
    void anotherNodeIsLetThrough() throws Exception {
        callAs("ROLE_node", "/api/mediaFile/%s/download");

        assertNotNull(chain.getRequest());
        verifyNoInteractions(mediaLibraryResolver, libraryAccessService, photoAccessService);
    }

    private void callAs(String role, String path) throws Exception {
        SecurityContextHolder.getContext().setAuthentication(new TestingAuthenticationToken("somebody", null, role));
        subject.doFilter(new MockHttpServletRequest("GET", path.formatted(mediaFileId)), response, chain);
    }
}
