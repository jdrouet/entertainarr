# Svelte web UI served by the same binary

The UI is a Svelte single-page app, built at image build time. The Rust binary serves its static files next to a JSON API, so production keeps one process and one container. The UI is reached on the LAN or through the existing Traefik reverse proxy, so the API needs real authentication.
