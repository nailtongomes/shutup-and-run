# The owner's monitor as a web panel: ghcr.io/nailtongomes/shutup-and-run-monitor.
# The release workflow copies the release's static musl binary here, checked
# against its SHA256SUMS, and pushes the image as <version> and latest.
# To build one yourself, put a musl binary here as ./shutup-and-run (AGENTS.md)
# and run `docker build -t shutup-and-run-monitor .`.
FROM scratch
COPY shutup-and-run /shutup-and-run
EXPOSE 8789 8790
LABEL org.opencontainers.image.source="https://github.com/nailtongomes/shutup-and-run"
LABEL org.opencontainers.image.description="The shutup-and-run monitor as a web panel, behind your reverse proxy: the owner signs in with a credential, a client opens a link that shows one server's running jobs, their logs and screens as the link allows"
LABEL org.opencontainers.image.licenses="MIT"
ENTRYPOINT ["/shutup-and-run", "monitor", "web"]
# monitor.json, the credential's hash, the links and the access log live in /data.
# Jobs' screens need --screen-url (a second name of your proxy) and go to 8790.
CMD ["--listen=0.0.0.0:8789", "--dir=/data", "--screen-listen=0.0.0.0:8790"]
