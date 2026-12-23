# Build from stdin so no local workspaces or credentials enter the build context:
# docker build -t holdback-session-clients - < bench/manual/session-clients.Dockerfile
FROM node:24-bookworm
ARG CLAUDE_CODE_VERSION=latest
ARG CODEX_VERSION=latest
ARG OPENCODE_VERSION=latest
ARG DSH_VERSION=latest
RUN npm install --global "@anthropic-ai/claude-code@${CLAUDE_CODE_VERSION}" "@openai/codex@${CODEX_VERSION}" \
        "@opencode/cli@${OPENCODE_VERSION}" "@deepseek-ai/dsh@${DSH_VERSION}" \
    && python3 --version && git --version
