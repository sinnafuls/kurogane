# The image install scripts of imported eggs run in. Build from this directory: docker build .
# What it holds is in packages.txt. Any change to this directory needs a new number in VERSION.

FROM debian:13.8-slim@sha256:faa19aad47c2bab02ff384beff2e98af8a452d6a089015a639b502e123d48979
LABEL org.opencontainers.image.source=https://github.com/sinnafuls/kurogane \
    org.opencontainers.image.description="Install scripts of Kurogane templates run in this image"
ENV DEBIAN_FRONTEND=noninteractive
COPY packages.txt /usr/share/kurogane/packages.txt
# SteamCMD is a 32-bit x86 program. Its libraries, the lib32 and :i386 lines, exist on amd64 only.
RUN if [ "$(dpkg --print-architecture)" = amd64 ]; then \
        dpkg --add-architecture i386; skip='^$'; \
    else \
        skip='^lib32|:i386$'; \
    fi \
    && apt-get update \
    && apt-get upgrade -y \
    && grep -vE "$skip" /usr/share/kurogane/packages.txt \
        | xargs apt-get install -y --no-install-recommends \
    && rm -rf /var/lib/apt/lists/*
# Ahead of the real programs on PATH. As root they are passed straight through.
COPY --chmod=0755 wrapper.sh /usr/local/bin/apt
RUN ln -s apt /usr/local/bin/apt-get && ln -s apt /usr/local/bin/dpkg
USER 988:988
CMD ["bash"]
