// The Go plugin of the spike: input and output roles over the length-prefixed socket and gRPC.
package main

import (
	"bufio"
	"context"
	"encoding/binary"
	"encoding/json"
	"io"
	"os"
	"slices"
	"strconv"
	"time"
	_ "unsafe"

	"google.golang.org/grpc"
	"google.golang.org/grpc/credentials/insecure"
	"google.golang.org/protobuf/proto"

	"fastpath/pb"
)

// nanotime is CLOCK_MONOTONIC, the clock the Rust side reads.
//
//go:linkname nanotime runtime.nanotime
func nanotime() int64

type plan struct{ size, rate, n, warm uint64 }

func check(err error) {
	if err != nil {
		panic(err)
	}
}
func num(s string) uint64 { v, err := strconv.ParseUint(s, 10, 64); check(err); return v }

func input(p plan, send func(*pb.Event)) {
	payload := make([]byte, p.size)
	start := nanotime() + 1e6
	for seq := uint64(0); seq < p.n; seq++ {
		if p.rate > 0 {
			if d := start + int64(seq*1e9/p.rate) - nanotime(); d > 0 {
				time.Sleep(time.Duration(d))
			}
		}
		send(&pb.Event{Seq: seq, T0: uint64(nanotime()), Payload: payload})
	}
	send(&pb.Event{Seq: p.n, Kind: 1})
}

func stats(v []int64) map[string]any {
	slices.Sort(v)
	q := func(f float64) float64 { return float64(v[min(len(v)-1, int(f*float64(len(v))))]) / 1000 }
	return map[string]any{"n": len(v), "p50": q(.5), "p99": q(.99), "p999": q(.999), "max": q(1)}
}

func output(p plan, recv func() *pb.Event) {
	var seg [3][]int64
	for i := range seg {
		seg[i] = make([]int64, 0, p.n)
	}
	var first, last int64
	for next := uint64(0); ; next++ {
		e := recv()
		t3 := nanotime()
		if e.Seq != next {
			panic("lost or reordered")
		}
		if e.Kind == 1 {
			break
		}
		if e.Seq == p.warm {
			first = t3
		}
		if e.Seq >= p.warm {
			last = t3
			seg[0] = append(seg[0], int64(e.T1-e.T0))
			seg[1] = append(seg[1], t3-int64(e.T2))
			seg[2] = append(seg[2], t3-int64(e.T0))
		}
	}
	eps := float64(len(seg[2])) / (float64(last-first) / 1e9)
	check(json.NewEncoder(os.Stdout).Encode(map[string]any{"in_brain": stats(seg[0]), "brain_out": stats(seg[1]), "loop": stats(seg[2]), "eps": eps}))
}

func fdFile(s string) *os.File {
	return os.NewFile(uintptr(num(s)), "sock")
}

func main() {
	a := os.Args[1:]
	p := plan{num(a[2]), num(a[3]), num(a[4]), num(a[5])}
	client := func() pb.BrainClient {
		c, err := grpc.NewClient("unix:"+a[1], grpc.WithTransportCredentials(insecure.NewCredentials()))
		check(err)
		return pb.NewBrainClient(c)
	}
	ctx := context.Background()
	switch a[0] {
	case "sock-input":
		f, buf := conn(a[1]), []byte(nil)
		input(p, func(e *pb.Event) {
			var err error
			buf, err = proto.MarshalOptions{}.MarshalAppend(append(buf[:0], 0, 0, 0, 0), e)
			check(err)
			binary.LittleEndian.PutUint32(buf, uint32(len(buf)-4))
			_, err = f.Write(buf)
			check(err)
		})
	case "sock-output":
		r, buf := bufio.NewReaderSize(conn(a[1]), 65536), []byte(nil)
		output(p, func() *pb.Event {
			var l [4]byte
			_, err := io.ReadFull(r, l[:])
			check(err)
			n := int(binary.LittleEndian.Uint32(l[:]))
			buf = slices.Grow(buf[:0], n)[:n]
			_, err = io.ReadFull(r, buf)
			check(err)
			e := &pb.Event{}
			check(proto.Unmarshal(buf, e))
			return e
		})
	case "grpc-input":
		s, err := client().Inputs(ctx)
		check(err)
		time.Sleep(300 * time.Millisecond)
		input(p, func(e *pb.Event) { check(s.Send(e)) })
		_, err = s.CloseAndRecv()
		check(err)
	case "grpc-output":
		s, err := client().Actions(ctx, &pb.Empty{})
		check(err)
		output(p, func() *pb.Event { e, err := s.Recv(); check(err); return e })
	}
}
