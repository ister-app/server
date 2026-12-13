package app.ister.server;

import org.springframework.http.HttpEntity;
import org.springframework.http.HttpMethod;
import org.springframework.http.ResponseEntity;
import org.springframework.http.client.JdkClientHttpRequestFactory;
import org.springframework.web.client.RestClient;
import org.springframework.web.util.DefaultUriBuilderFactory;

import java.net.http.HttpClient;

/**
 * The one call the integration tests make against the running server, on {@link RestClient}.
 * It keeps the shape of {@code RestTemplate.exchange} (deprecated for removal): the URL is encoded
 * the same way, and a 4xx/5xx answer throws the same {@code HttpClientErrorException} subclasses.
 */
final class TestRest {

    private final RestClient client;

    TestRest() {
        DefaultUriBuilderFactory uris = new DefaultUriBuilderFactory();
        uris.setEncodingMode(DefaultUriBuilderFactory.EncodingMode.URI_COMPONENT);
        this.client = RestClient.builder()
                .requestFactory(new JdkClientHttpRequestFactory(
                        HttpClient.newBuilder().version(HttpClient.Version.HTTP_1_1).build()))
                .uriBuilderFactory(uris)
                .build();
    }

    <T> ResponseEntity<T> exchange(String url, HttpMethod method, HttpEntity<?> request, Class<T> responseType) {
        RestClient.RequestBodySpec spec = client.method(method).uri(url)
                .headers(headers -> headers.addAll(request.getHeaders()));
        Object body = request.getBody();
        if (body != null) {
            spec.body(body);
        }
        return spec.retrieve().toEntity(responseType);
    }
}
