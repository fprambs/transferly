#!/bin/sh
# Installs or updates Transferly with Docker in one command, without cloning the repository:
#
#   curl -fsSL https://raw.githubusercontent.com/fprambs/transferly/main/install.sh | sh
#   curl -fsSL https://raw.githubusercontent.com/fprambs/transferly/main/install.sh | TRANSFERLY_DOMAIN=transferly.example.com sh
#
# It downloads the compose.yaml of the latest release (or of TRANSFERLY_VERSION) into TRANSFERLY_DIR (~/transferly-server by default),
# writes a .env with a random database password the first time, and starts the stack. With TRANSFERLY_DOMAIN it also starts Caddy,
# which serves that domain over HTTPS with a certificate of its own; behind a proxy of your own, set TRANSFERLY_BASE_URL to the
# address people open instead. Running it again updates to the newer release and keeps the
# data and the .env.
set -eu

repo=https://github.com/fprambs/transferly
dir=${TRANSFERLY_DIR:-$HOME/transferly-server}

fail() {
  echo "transferly: $*" >&2
  exit 1
}

command -v curl >/dev/null || fail "curl is needed"
command -v docker >/dev/null || fail "Docker is needed: https://docs.docker.com/engine/install/"
docker compose version >/dev/null 2>&1 || fail "Docker Compose v2 is needed (docker compose)"

version=${TRANSFERLY_VERSION:-}
if [ -z "$version" ]; then
  version=$(curl -fsSLI -o /dev/null -w '%{url_effective}' "$repo/releases/latest" | sed 's#.*/##')
fi
case "$version" in
  v[0-9]*) ;;
  *) fail "could not find the latest release; set TRANSFERLY_VERSION, such as v1.1.2" ;;
esac

mkdir -p "$dir"
cd "$dir"
[ ! -e compose.build.yaml ] || fail "$dir is a clone of the repository; set TRANSFERLY_DIR to another folder"
curl -fsSL -o compose.yaml.next "https://raw.githubusercontent.com/fprambs/transferly/$version/compose.yaml"
mv compose.yaml.next compose.yaml

if [ ! -f .env ]; then
  umask 077
  password=$(LC_ALL=C tr -dc 'A-Za-z0-9' </dev/urandom | head -c 32)
  {
    echo "TRANSFERLY_DB_PASSWORD=$password"
    if [ -n "${TRANSFERLY_DOMAIN:-}" ]; then
      echo "TRANSFERLY_DOMAIN=$TRANSFERLY_DOMAIN"
      echo "TRANSFERLY_BASE_URL=https://$TRANSFERLY_DOMAIN"
      echo "COMPOSE_PROFILES=https"
    elif [ -n "${TRANSFERLY_BASE_URL:-}" ]; then
      echo "TRANSFERLY_BASE_URL=$TRANSFERLY_BASE_URL"
    fi
  } >.env
  umask 022
fi

docker compose pull -q
docker compose up -d --wait

address=$(sed -n 's/^TRANSFERLY_BASE_URL=//p' .env)
echo "Transferly $version is running in $dir: open ${address:-http://localhost:8080}"
echo "The terminal client: curl --proto '=https' --tlsv1.2 -LsSf $repo/releases/latest/download/transferly-tui-installer.sh | sh"
