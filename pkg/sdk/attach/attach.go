//go:build unix

// Package attach lets a host attach devices that it holds, over the two calls of the Body contract. It
// gives the host the sockets that a plugin inherits, so that a plugin.Session works on them, the
// receiver's check with it.
package attach

import (
	"context"
	"crypto/rand"
	"errors"
	"fmt"
	"io"
	"net"
	"os"
	"syscall"
	"time"

	"golang.org/x/sys/unix"
	"google.golang.org/grpc"
	"google.golang.org/protobuf/proto"

	bodyv1alpha1 "github.com/garamsh/adam/pkg/sdk/contract/adam/body/v1alpha1"
	pluginv1alpha1 "github.com/garamsh/adam/pkg/sdk/contract/adam/plugin/v1alpha1"
	"github.com/garamsh/adam/pkg/sdk/frame"
)

const (
	// maxMessage is the most bytes of a message of the Body contract.
	maxMessage = 16 << 20
	// lastWords is how long a host that closed its sockets waits until the core has read what it said.
	lastWords = 10 * time.Second
)

var (
	// ErrClosed is returned by Wait when the host closed the sockets.
	ErrClosed = errors.New("the host closed its sockets")
	errEmpty  = errors.New("the core sent an empty message")
	errEnded  = errors.New("the core ended the call")
)

// Attachment holds the host's ends of the two sockets.
type Attachment struct {
	// Main is the main socket, for plugin.Open.
	Main net.Conn
	// Halt is the halt socket.
	Halt net.Conn

	over chan struct{}
	err  error
}

// Wait waits until the attachment is over and returns why: the status of the Body contract, or
// ErrClosed. Both sockets are closed on the other side then. A host that exits before Wait returns can
// lose what it said last.
func (a *Attachment) Wait() error {
	<-a.over
	return a.err
}

// Open attaches the devices of a connection that the spec gives to the host. The two clients have a
// gRPC connection each, so that a halt does not wait behind the sound. A refusal is told like every
// other end, by Wait. The attachment is over when ctx is.
func Open(ctx context.Context, main, halts bodyv1alpha1.BodyServiceClient, connection string) (*Attachment, error) {
	mainHere, mainThere, err := pair()
	if err != nil {
		return nil, err
	}
	haltHere, haltThere, err := pair()
	if err != nil {
		return nil, errors.Join(err, mainHere.Close(), mainThere.Close())
	}
	a := &Attachment{Main: mainHere, Halt: haltHere, over: make(chan struct{})}
	open := &bodyv1alpha1.Attachment{Connection: connection, Attachment: rand.Text()}
	go func() {
		defer close(a.over)
		defer mainThere.Close()
		defer haltThere.Close()
		a.err = carryBoth(ctx, main, halts, open, mainThere, haltThere)
	}()
	return a, nil
}

func carryBoth(ctx context.Context, main, halts bodyv1alpha1.BodyServiceClient, open *bodyv1alpha1.Attachment, mainSocket, haltSocket net.Conn) error {
	ctx, cancel := context.WithCancel(ctx)
	defer cancel()
	mainOver, haltOver := make(chan error, 1), make(chan error, 1)
	go func() { mainOver <- carryMain(ctx, main, open, mainSocket) }()
	go func() { haltOver <- carryHalts(ctx, halts, open, haltSocket) }()
	// One that is over takes the other with it.
	select {
	case err := <-mainOver:
		return err
	case err := <-haltOver:
		if errors.Is(err, ErrClosed) {
			// A host closes both sockets, and this call must not end before what it said on the other
			// has arrived.
			select {
			case <-mainOver:
			case <-time.After(lastWords):
			}
		}
		return err
	}
}

func carryMain(ctx context.Context, client bodyv1alpha1.BodyServiceClient, open *bodyv1alpha1.Attachment, socket net.Conn) error {
	call, err := client.Attach(ctx, grpc.MaxCallRecvMsgSize(maxMessage), grpc.MaxCallSendMsgSize(maxMessage))
	if err != nil {
		return err
	}
	brought, closed := carry(call, socket, &bodyv1alpha1.AttachRequest{Message: &bodyv1alpha1.AttachRequest_Open{Open: open}},
		func(answer *bodyv1alpha1.AttachResponse) proto.Message { return answer.GetToConnection() },
		func() (proto.Message, *bodyv1alpha1.AttachRequest) {
			said := &pluginv1alpha1.PluginToCore{}
			return said, &bodyv1alpha1.AttachRequest{Message: &bodyv1alpha1.AttachRequest_FromConnection{FromConnection: said}}
		})
	select {
	case err := <-brought:
		return err
	case <-closed:
	}
	// The core has read all of it when it ends its side too.
	if err := call.CloseSend(); err != nil {
		return fmt.Errorf("end the call: %w", err)
	}
	select {
	case <-brought:
	case <-time.After(lastWords):
	}
	return ErrClosed
}

// carryHalts leaves the call open when the host closed its socket. It ends with ctx.
func carryHalts(ctx context.Context, client bodyv1alpha1.BodyServiceClient, open *bodyv1alpha1.Attachment, socket net.Conn) error {
	call, err := client.AttachHalts(ctx)
	if err != nil {
		return err
	}
	brought, closed := carry(call, socket, &bodyv1alpha1.AttachHaltsRequest{Message: &bodyv1alpha1.AttachHaltsRequest_Open{Open: open}},
		func(answer *bodyv1alpha1.AttachHaltsResponse) proto.Message { return answer.GetToConnection() },
		func() (proto.Message, *bodyv1alpha1.AttachHaltsRequest) {
			said := &pluginv1alpha1.HaltToCore{}
			return said, &bodyv1alpha1.AttachHaltsRequest{Message: &bodyv1alpha1.AttachHaltsRequest_FromConnection{FromConnection: said}}
		})
	select {
	case err := <-brought:
		return err
	case <-closed:
		return ErrClosed
	}
}

// carry opens the call and carries messages both ways between it and the socket. brought tells why the
// core's side is over, and closed is closed once the host closed the socket and all it said is on its
// way. next gives a message to read into, and the request that holds it.
func carry[Req, Res any](call grpc.BidiStreamingClient[Req, Res], socket net.Conn, open *Req, take func(*Res) proto.Message, next func() (proto.Message, *Req)) (brought <-chan error, closed <-chan struct{}) {
	over, done := make(chan error, 1), make(chan struct{})
	go func() { over <- bring(call, socket, take) }()
	go func() {
		// When a message cannot be sent, the core's side of the call tells why.
		if call.Send(open) != nil {
			return
		}
		for {
			said, request := next()
			if frame.Read(socket, said) != nil {
				close(done)
				return
			}
			if call.Send(request) != nil {
				return
			}
		}
	}()
	return over, done
}

func bring[Req, Res any](call grpc.BidiStreamingClient[Req, Res], socket net.Conn, take func(*Res) proto.Message) error {
	gone := false
	for {
		answer, err := call.Recv()
		if errors.Is(err, io.EOF) {
			return errEnded
		}
		if err != nil {
			return err
		}
		message := take(answer)
		if !message.ProtoReflect().IsValid() {
			return errEmpty
		}
		// A host that closed its socket reads no more, and the core may still say something.
		gone = gone || frame.Write(socket, message) != nil
	}
}

// pair returns two connected sockets, which no program that this process starts inherits.
func pair() (here, there net.Conn, err error) {
	syscall.ForkLock.RLock()
	descriptors, err := unix.Socketpair(unix.AF_UNIX, unix.SOCK_STREAM, 0)
	if err == nil {
		unix.CloseOnExec(descriptors[0])
		unix.CloseOnExec(descriptors[1])
	}
	syscall.ForkLock.RUnlock()
	if err != nil {
		return nil, nil, fmt.Errorf("make a pair of sockets: %w", err)
	}
	here, err = conn(descriptors[0])
	there, otherErr := conn(descriptors[1])
	if err = errors.Join(err, otherErr); err != nil {
		if here != nil {
			_ = here.Close()
		}
		if there != nil {
			_ = there.Close()
		}
		return nil, nil, err
	}
	return here, there, nil
}

func conn(descriptor int) (net.Conn, error) {
	file := os.NewFile(uintptr(descriptor), "attachment")
	defer file.Close()
	c, err := net.FileConn(file)
	if err != nil {
		return nil, fmt.Errorf("take a socket: %w", err)
	}
	return c, nil
}
