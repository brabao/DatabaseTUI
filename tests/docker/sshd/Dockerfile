# The SSH servers of the integration tests (`ssh-bastion` and `ssh-inner` in
# compose.yaml): OpenSSH on Alpine with user `dbtui`. The keys
# (tests/fixtures/ssh, test-only) and the password come from compose at run
# time; see entrypoint.sh.
FROM alpine:3.20

RUN apk add --no-cache openssh \
    && adduser -D -s /bin/sh dbtui \
    && install -d -o dbtui -g dbtui -m 700 /home/dbtui/.ssh \
    && rm -f /etc/ssh/ssh_host_*

COPY sshd_config /etc/ssh/sshd_config
COPY entrypoint.sh /usr/local/bin/entrypoint.sh

EXPOSE 22
ENTRYPOINT ["sh", "/usr/local/bin/entrypoint.sh"]
