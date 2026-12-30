package app.ister.core.config;

import app.ister.core.service.LibraryAccessService;
import app.ister.core.service.MediaLibraryResolver;
import app.ister.core.service.PhotoAccessService;
import app.ister.core.service.StreamTokenService;
import jakarta.servlet.DispatcherType;
import org.springframework.beans.factory.annotation.Value;
import org.springframework.context.annotation.Bean;
import org.springframework.context.annotation.Configuration;
import org.springframework.http.HttpMethod;
import org.springframework.http.HttpStatus;
import org.springframework.security.config.annotation.method.configuration.EnableMethodSecurity;
import org.springframework.security.config.annotation.web.builders.HttpSecurity;
import org.springframework.security.config.annotation.web.configuration.EnableWebSecurity;
import org.springframework.security.config.annotation.web.configurers.AbstractHttpConfigurer;
import org.springframework.security.config.http.SessionCreationPolicy;
import org.springframework.security.oauth2.core.OAuth2TokenValidator;
import org.springframework.security.oauth2.core.OAuth2TokenValidatorResult;
import org.springframework.security.oauth2.jwt.Jwt;
import org.springframework.security.oauth2.server.resource.authentication.JwtAuthenticationConverter;
import org.springframework.security.oauth2.server.resource.authentication.JwtGrantedAuthoritiesConverter;
import org.springframework.security.oauth2.server.resource.web.authentication.BearerTokenAuthenticationFilter;
import org.springframework.security.web.SecurityFilterChain;

import java.net.URI;

import static org.springframework.security.config.Customizer.withDefaults;

@Configuration
@EnableMethodSecurity(prePostEnabled = true, securedEnabled = true)
@EnableWebSecurity
public class OIDCSecurityConfig {

    private static final String USER = "user";
    private static final String ADMIN = "admin";
    private static final String NODE = "node";

    private final StreamTokenService streamTokenService;
    private final MediaLibraryResolver mediaLibraryResolver;
    private final LibraryAccessService libraryAccessService;
    private final PhotoAccessService photoAccessService;

    public OIDCSecurityConfig(StreamTokenService streamTokenService,
                              MediaLibraryResolver mediaLibraryResolver,
                              LibraryAccessService libraryAccessService,
                              PhotoAccessService photoAccessService) {
        this.photoAccessService = photoAccessService;
        this.streamTokenService = streamTokenService;
        this.mediaLibraryResolver = mediaLibraryResolver;
        this.libraryAccessService = libraryAccessService;
    }

    @Bean
    public SecurityFilterChain filterChain(HttpSecurity http,
            @Value("${app.ister.server.url}") String serverUrl) {
        String pathPrefix = extractPathPrefix(serverUrl);
        http
                .oauth2ResourceServer(oauth2 -> oauth2.jwt(jwt -> jwt
                        .jwtAuthenticationConverter(jwtAuthenticationConverter()))
                )
                .addFilterBefore(new StreamTokenAuthenticationFilter(streamTokenService, pathPrefix), BearerTokenAuthenticationFilter.class)
                .addFilterAfter(new MediaAccessEnforcementFilter(mediaLibraryResolver, libraryAccessService, photoAccessService, pathPrefix), BearerTokenAuthenticationFilter.class)
                .authorizeHttpRequests(authorize -> authorize
                        // sendError() runs the chain again for the error page, where a stream token is
                        // not looked at: without this every 404 of a player would reach it as a 401.
                        .dispatcherTypeMatchers(DispatcherType.ERROR).permitAll()
                        .requestMatchers("/v3/api-docs/**").permitAll()
                        .requestMatchers("/swagger-ui/**").permitAll()
                        .requestMatchers("/graphiql/**").permitAll()
                        .requestMatchers("/graphiql").permitAll()
                        .requestMatchers("/graphql").permitAll()
                        .requestMatchers("/actuator/**").permitAll()
                        .requestMatchers("/.well-known/ister").permitAll()
                        // Clock probe for listen-along sync: must stay auth-free
                        // so the RTT measurement is as light as possible.
                        .requestMatchers("/time").permitAll()
                        // Between nodes only. A user may ask whether a media file is still there (HEAD);
                        // MediaAccessEnforcementFilter decides whether that file is theirs to ask about.
                        .requestMatchers(HttpMethod.HEAD, "/mediaFile/**").hasAnyRole(NODE, USER, ADMIN)
                        .requestMatchers("/mediaFile/**", "/mediaFileStream/**", "/cache/upload/**", "/transcode/upload/**")
                        .hasRole(NODE)
                        // Not merely authenticated(): the realm may hold people who are no user of Ister.
                        .anyRequest().hasAnyRole(USER, ADMIN, NODE)
                )
                .sessionManagement(sm -> sm.sessionCreationPolicy(SessionCreationPolicy.STATELESS))
                .csrf(AbstractHttpConfigurer::disable)
                .exceptionHandling(eh -> eh.authenticationEntryPoint((request, response, authException) ->
                    response.sendError(HttpStatus.UNAUTHORIZED.value(), HttpStatus.UNAUTHORIZED.getReasonPhrase())))
                .cors(withDefaults());
        return http.build();
    }

    private static String extractPathPrefix(String url) {
        String path = URI.create(url).getPath();
        if (path == null || path.equals("/")) return "";
        return path.endsWith("/") ? path.substring(0, path.length() - 1) : path;
    }

    /**
     * Opt-in audience check ({@code OIDC_AUDIENCE}). Spring Boot folds every
     * {@code OAuth2TokenValidator<Jwt>} bean into the auto-configured {@code JwtDecoder}, so the
     * check covers HTTP and the websocket {@code connection_init} alike without replacing the
     * decoder. An empty property yields a pass-through validator: today's behaviour.
     */
    @Bean
    public OAuth2TokenValidator<Jwt> audienceValidator(
            @Value("${app.ister.server.oidc.audience:}") String audience) {
        return audienceValidatorFor(audience);
    }

    static OAuth2TokenValidator<Jwt> audienceValidatorFor(String audience) {
        if (audience == null || audience.isBlank()) {
            return jwt -> OAuth2TokenValidatorResult.success();
        }
        return new AudienceOrAzpValidator(audience.trim());
    }

    @Bean
    public JwtAuthenticationConverter jwtAuthenticationConverter() {
        JwtGrantedAuthoritiesConverter grantedAuthoritiesConverter = new JwtGrantedAuthoritiesConverter();
        grantedAuthoritiesConverter.setAuthorityPrefix("ROLE_");
        grantedAuthoritiesConverter.setAuthoritiesClaimName("roles");

        JwtAuthenticationConverter jwtAuthenticationConverter = new JwtAuthenticationConverter();
        jwtAuthenticationConverter.setJwtGrantedAuthoritiesConverter(grantedAuthoritiesConverter);
        return jwtAuthenticationConverter;
    }
}
