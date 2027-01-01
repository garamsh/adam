package cli

import (
	"context"
	"crypto/rand"
	"errors"
	"fmt"
	"io"
	"net"
	"time"

	"google.golang.org/grpc"
	"google.golang.org/grpc/backoff"
	"google.golang.org/grpc/codes"
	"google.golang.org/grpc/credentials/insecure"
	grpcstatus "google.golang.org/grpc/status"

	bodyv1alpha1 "github.com/garamsh/adam/pkg/sdk/contract/adam/body/v1alpha1"
	textv1alpha1 "github.com/garamsh/adam/pkg/sdk/contract/adam/text/v1alpha1"
)

// maxMessage is the most bytes of a message of the Body contract.
const maxMessage = 16 << 20

// source names who says what the command line passes on.
const source = "person"

// client is a caller of one body's core.
type client struct {
	conn *grpc.ClientConn
	body bodyv1alpha1.BodyServiceClient
	wait time.Duration
}

// dial makes a client of the core's socket. It connects at the first call, and again after the core
// was started anew.
func dial(body bodyFolder) (*client, error) {
	// The path goes to the dialer as it is; in a target of gRPC it would be read as a URL.
	dialer := func(ctx context.Context, _ string) (net.Conn, error) {
		return (&net.Dialer{}).DialContext(ctx, "unix", body.bodySocket())
	}
	conn, err := grpc.NewClient("passthrough:///localhost",
		grpc.WithContextDialer(dialer),
		grpc.WithTransportCredentials(insecure.NewCredentials()),
		// A core that was started again is found soon; gRPC's own delay grows to two minutes.
		grpc.WithConnectParams(grpc.ConnectParams{
			Backoff: backoff.Config{BaseDelay: 100 * time.Millisecond, Multiplier: 1.6, MaxDelay: time.Second},
		}),
		grpc.WithDefaultCallOptions(grpc.MaxCallRecvMsgSize(maxMessage), grpc.MaxCallSendMsgSize(maxMessage)),
	)
	if err != nil {
		return nil, fmt.Errorf("make a client of the core: %w", err)
	}
	return &client{conn: conn, body: bodyv1alpha1.NewBodyServiceClient(conn)}, nil
}

func (c *client) close() { _ = c.conn.Close() }

// answers says whether a program accepts a connection on a socket.
func answers(socket string) bool {
	conn, err := net.DialTimeout("unix", socket, time.Second)
	if err != nil {
		return false
	}
	_ = conn.Close()
	return true
}

// notRunning says why a body that no `adam run` holds is not served.
func notRunning(body bodyFolder) error {
	if answers(body.bodySocket()) {
		return fmt.Errorf("no `adam run` holds %s, but its core still answers: `adam status`, `say`, `halt`, `resume` and `forget` reach it", body.name)
	}
	return fmt.Errorf("%s does not run; `adam run <spec.yaml>` starts it", body.name)
}

// withCore calls with a client of a body that runs, or whose core outlived its `adam run`.
func (a App) withCore(name string, use func(*client) error) error {
	body, err := a.folder(name)
	if err != nil {
		return err
	}
	running, err := body.running()
	if err != nil {
		return err
	}
	if !running && !answers(body.bodySocket()) {
		return notRunning(body)
	}
	c, err := dial(body)
	if err != nil {
		return err
	}
	defer c.close()
	c.wait = a.Timing.CallWait
	return use(c)
}

// again sends a call until it is answered, since every call of the contract can be repeated without
// harm and a core that is starting, or being started again, answers soon.
func again[T any](ctx context.Context, wait time.Duration, call func(context.Context) (T, error)) (T, error) {
	return againAfter(ctx, wait, min(wait, 5*time.Second), call)
}

// againAfter is again for a call that the core may take so long to answer.
func againAfter[T any](ctx context.Context, wait, answer time.Duration, call func(context.Context) (T, error)) (T, error) {
	ctx, cancel := context.WithTimeout(ctx, wait)
	defer cancel()
	for {
		attempt, done := context.WithTimeout(ctx, answer)
		answer, err := call(attempt)
		done()
		if !unanswered(err) {
			return answer, plain(err)
		}
		select {
		case <-ctx.Done():
			return answer, fmt.Errorf("gave up on the core after %s: %w", wait, plain(err))
		case <-time.After(100 * time.Millisecond):
		}
	}
}

func unanswered(err error) bool {
	code := grpcstatus.Code(err)
	return code == codes.Unavailable || code == codes.DeadlineExceeded
}

// plain keeps the core's sentence and drops gRPC's words around it.
func plain(err error) error {
	if err == nil {
		return nil
	}
	if status, ok := grpcstatus.FromError(err); ok {
		return errors.New(status.Message())
	}
	return err
}

func (c *client) say(ctx context.Context, brain, text string) (uint64, error) {
	request := &bodyv1alpha1.SayRequest{
		Key:    rand.Text(),
		Brain:  brain,
		Source: source,
		Heard:  &textv1alpha1.Heard{Text: text},
	}
	response, err := again(ctx, c.wait, func(ctx context.Context) (*bodyv1alpha1.SayResponse, error) {
		return c.body.Say(ctx, request)
	})
	return response.GetInput(), err
}

// forget returns the units that have not deleted their part yet.
func (c *client) forget(ctx context.Context, brain string) ([]string, error) {
	request := &bodyv1alpha1.ForgetRequest{Key: rand.Text(), Brain: brain}
	// The core waits for the units, so one attempt gets all the time there is.
	response, err := againAfter(ctx, c.wait, c.wait, func(ctx context.Context) (*bodyv1alpha1.ForgetResponse, error) {
		return c.body.Forget(ctx, request)
	})
	return response.GetUnitsLeft(), err
}

func (c *client) status(ctx context.Context) (*bodyv1alpha1.Status, error) {
	response, err := again(ctx, c.wait, func(ctx context.Context) (*bodyv1alpha1.GetStatusResponse, error) {
		return c.body.GetStatus(ctx, &bodyv1alpha1.GetStatusRequest{})
	})
	return response.GetStatus(), err
}

func (c *client) halt(ctx context.Context, reason string) (uint64, error) {
	response, err := again(ctx, c.wait, func(ctx context.Context) (*bodyv1alpha1.HaltResponse, error) {
		return c.body.Halt(ctx, &bodyv1alpha1.HaltRequest{Reason: reason})
	})
	return response.GetNumber(), err
}

// resume ends the halt the person named, and never a newer one.
func (c *client) resume(ctx context.Context, out io.Writer, name string, number uint64) error {
	var newer bool
	response, err := again(ctx, c.wait, func(ctx context.Context) (*bodyv1alpha1.ResumeResponse, error) {
		response, err := c.body.Resume(ctx, &bodyv1alpha1.ResumeRequest{Number: number})
		newer = grpcstatus.Code(err) == codes.FailedPrecondition
		return response, err
	})
	if newer {
		status, statusErr := c.status(ctx)
		if statusErr != nil {
			return errors.Join(err, statusErr)
		}
		return fmt.Errorf("halt %d is not the newest, so %s stays halted: %s", number, name, haltText(status.GetHalt()))
	}
	if err != nil {
		return err
	}
	if halt := response.GetHalt(); halt.GetHalted() {
		fmt.Fprintf(out, "halt %d is over, and %s is halted since: %s\n", number, name, printable(haltText(halt)))
		return nil
	}
	fmt.Fprintf(out, "%s goes on\n", name)
	return nil
}

func (a App) stop(ctx context.Context, args []string) error {
	if len(args) != 1 {
		return errUsage
	}
	body, err := a.folder(args[0])
	if err != nil {
		return err
	}
	// `adam run` takes the lock before it listens, so the socket is tried for a while.
	ctx, cancel := context.WithTimeout(ctx, 2*a.Timing.StopWait+10*time.Second)
	defer cancel()
	for {
		running, err := body.running()
		if err != nil {
			return err
		}
		if !running {
			for _, socket := range []string{body.bodySocket(), body.launcherSocket()} {
				if answers(socket) {
					return fmt.Errorf("no `adam run` holds %s, so there is none to stop, but a program still answers on %s; %s", body.name, socket, howToEnd(socket))
				}
			}
			fmt.Fprintf(a.Stdout, "%s does not run\n", body.name)
			return nil
		}
		conn, err := (&net.Dialer{}).DialContext(ctx, "unix", body.stopSocket())
		if err == nil {
			deadline, _ := ctx.Deadline()
			_ = conn.SetDeadline(deadline)
			answer, readErr := io.ReadAll(conn)
			_ = conn.Close()
			if string(answer) == stopped {
				fmt.Fprintf(a.Stdout, "%s is stopped; `adam run` with its spec starts it where it was\n", body.name)
				return nil
			}
			if readErr != nil {
				return fmt.Errorf("wait for %s to stop: %w", body.name, readErr)
			}
		}
		select {
		case <-ctx.Done():
			return fmt.Errorf("%s did not stop in time", body.name)
		case <-time.After(100 * time.Millisecond):
		}
	}
}
