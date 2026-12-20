package app.ister.worker.clients;

import app.ister.tmdbapi.api.DefaultApi;

/**
 * The TMDB API as a Spring HTTP service client: {@link DefaultApi} is generated from the OpenAPI
 * spec as an {@code @HttpExchange} interface, and {@code TmdbClientConfig} registers this type and
 * configures the {@code RestClient} behind it.
 */
public interface TmdbClient extends DefaultApi {
}
