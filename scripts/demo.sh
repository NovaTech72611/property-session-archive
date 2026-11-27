#!/bin/sh
set -eu

curl --request POST http://127.0.0.1:8080/maintenance/session \
  --header 'Content-Type: application/json' \
  --data '{"request_id":"MX-1042","property_id":"cedar-court","tenant_id":"tenant-28","summary":"Check kitchen leak","inspection_due":"2026-10-02"}'

