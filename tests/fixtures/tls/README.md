# Test-only TLS certificates

**For the MongoDB integration tests only: public, committed, and protecting nothing. Never trust `ca.pem` anywhere else.**
`ca.pem` is the test CA (its key was deleted); `server.pem` is the server's certificate and key. Regenerate both with `tests/fixtures/tls/generate.sh`.
