FROM python:3.11-slim-bookworm

ENV PYTHONUNBUFFERED=1 \
    TTS_ENGINE=edge \
    KOKORO_MODEL_DIR=/data/kokoro \
    KOKORO_DEFAULT_VOICE=zf_001 \
    EDGE_DEFAULT_VOICE=zh-CN-XiaoxiaoNeural

RUN apt-get update \
    && apt-get install -y --no-install-recommends \
        ca-certificates \
        espeak-ng \
        ffmpeg \
        libgomp1 \
    && rm -rf /var/lib/apt/lists/*

WORKDIR /app

COPY requirements.txt .
RUN pip install --no-cache-dir --timeout 300 --retries 10 \
        -i https://mirrors.aliyun.com/pypi/simple/ \
        --trusted-host mirrors.aliyun.com \
        -r requirements.txt

COPY server.py .
COPY tts_service ./tts_service

VOLUME ["/data/kokoro"]
EXPOSE 5000

HEALTHCHECK --interval=15s --timeout=5s --start-period=300s --retries=10 \
    CMD python -c "import urllib.request; urllib.request.urlopen('http://127.0.0.1:5000/health', timeout=3)"

CMD ["uvicorn", "server:app", "--host", "0.0.0.0", "--port", "5000"]
