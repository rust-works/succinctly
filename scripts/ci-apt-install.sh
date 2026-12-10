#!/usr/bin/env bash
# Install apt packages on a CI runner, retrying the transient mirror and DNS failures that
# otherwise fail a job before it starts (#8651, after #6994).
#
# usage: scripts/ci-apt-install.sh PACKAGE...
#
# `apt-get update` and `install` run as a pair, because a failed `update` leaves stale indexes
# for the `install`. Each attempt passes apt's own retry and timeout options; a failed attempt
# prints a `::warning::` and sleeps APT_RETRY_DELAY seconds times the attempt number (default 10)
# before the next, up to APT_ATTEMPTS attempts (default 3). Exit 0 on success, 1 when every
# attempt failed, 2 on a usage error.
set -uo pipefail

if [ "$#" -eq 0 ]; then
    echo "usage: $0 PACKAGE..." >&2
    exit 2
fi

attempts=${APT_ATTEMPTS:-3}
delay=${APT_RETRY_DELAY:-10}
opts=(-o Acquire::Retries=5 -o Acquire::http::Timeout=30 -o Acquire::https::Timeout=30)
sudo=()
[ "$(id -u)" -eq 0 ] || sudo=(sudo)

i=1
while :; do
    ${sudo[@]+"${sudo[@]}"} apt-get "${opts[@]}" update \
        && ${sudo[@]+"${sudo[@]}"} apt-get "${opts[@]}" install -y "$@" && exit 0
    status=$?
    if [ "$i" -ge "$attempts" ]; then
        echo "::error::apt-get failed after $attempts attempts (last exit $status)"
        exit 1
    fi
    wait=$((delay * i))
    echo "::warning::apt-get failed (attempt $i of $attempts, exit $status); retrying in ${wait}s"
    sleep "$wait"
    i=$((i + 1))
done
