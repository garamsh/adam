#!/bin/bash
# One short run of every bench, six at a time, to see that each works. Not a measurement.
D=$1; X=target/release/fastpath
one() { o=$(timeout 25 "$X" "$@" 2>&1); r=$?; echo "$(tail -4 <<<"$o" | cut -c1-900)"; [ $r = 0 ] || echo "FAILED($r): $*"; }
t() { while [ "$(jobs -rp | wc -l)" -ge 6 ]; do wait -n; done; one "$@" & }
for k in chan tokio-chan sock sock-tokio sock-go grpc grpc-go ring-futex ring-eventfd ring-spin50 iox sock-hub ring-futex-hub ring-spinall; do
  t loop $k 200 2000 1 0 none "$D"; t loop $k 4096 0 20000 0 none "$D"; done
for r in side inline; do t loop sock 200 2000 1 0 $r "$D"; done
t loop sock 200 60 1 0 inline-sync "$D"
FP_SLICE_US=100 t loop sock 200 2000 1 1 none "$D"
for k in copy shm-copy shm-ref shm-ref-sock dmabuf perframe nohold; do t frame $k 60 1 0 0; t frame $k 60 1 50 0; done
t crash 0; t crash 1
for k in fifo socket shm drain credit; do t stop $k 100 10 0; done
t stream 0 1000 0 10 0; t stream 1 1000 0 10 0; t stream 0 100 1000 10 0; t stream 1 100 1000 10 0
t wasm guest/target/wasm32-wasip2/release/guest.wasm 0
wait
