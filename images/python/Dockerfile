# The light image of `POST /api/run` (docs/runbooks/rodar-scripts.md): one
# small Python script, with httpx, requests and beautifulsoup4. run.py says
# what it takes. The same two files run on a Windows server (src/quick.rs).
# The libraries are pure Python: put together on the machine that builds, and
# copied, so the arm64 image needs no emulator.
FROM --platform=$BUILDPLATFORM python:3.13-alpine AS libraries
COPY requirements.txt /requirements.txt
RUN pip install --no-cache-dir --no-compile --disable-pip-version-check --target /libraries \
      --root-user-action=ignore --require-hashes --only-binary=:all: -r /requirements.txt
# The official image comes without compiled modules, and nobody can write
# them later: each start would compile httpx and half of the standard library
# again. Checked by the source's hash, so they hold for the other processor.
RUN set -e; lib=/usr/local/lib/python3.13; cp -r /libraries/. "$lib/site-packages/"; \
    find "$lib" -name '*.pyc' -delete; \
    python -m compileall -q -j 0 --invalidation-mode checked-hash \
      -x '/(test|tests|idlelib|tkinter|turtledemo|ensurepip|lib2to3|pip)/' "$lib"; \
    mkdir /compiled; cd "$lib"; find . -name '*.pyc' | tar -cf - -T - | tar -xf - -C /compiled

FROM python:3.13-alpine
COPY --from=libraries /libraries /usr/local/lib/python3.13/site-packages
COPY --from=libraries /compiled /usr/local/lib/python3.13
COPY run.py /app/run.py
ENV PYTHONUNBUFFERED=1 PYTHONDONTWRITEBYTECODE=1 HOME=/tmp
WORKDIR /tmp
USER 65534:65534
LABEL org.opencontainers.image.source="https://github.com/nailtongomes/shutup-and-run"
LABEL org.opencontainers.image.description="Runs one small Python script (SCRIPT_URL or SCRIPT_CODE) for shutup-and-run"
ENTRYPOINT ["python", "/app/run.py"]
