package cli

import (
	"context"
	"errors"
	"flag"
	"fmt"
	"io"
	"io/fs"
	"os"
	"strconv"
	"strings"
	"syscall"
	"time"

	"google.golang.org/protobuf/encoding/protojson"

	bodyv1alpha1 "github.com/garamsh/adam/pkg/sdk/contract/adam/body/v1alpha1"
)

// events follows the events of a body. Without --after it goes on after the last event it showed,
// which it keeps in the body's folder.
func (a App) events(ctx context.Context, args []string) error {
	set := flag.NewFlagSet("events", flag.ContinueOnError)
	after := set.Uint64("after", 0, "show the events after this one, and leave the kept place alone")
	asJSON := set.Bool("json", false, "one event of protobuf's JSON form on each line")
	rest, err := a.parse(set, args)
	if err != nil {
		return err
	}
	if len(rest) != 1 {
		return errUsage
	}
	keep := true
	set.Visit(func(f *flag.Flag) { keep = keep && f.Name != "after" })

	body, err := a.folder(rest[0])
	if err != nil {
		return err
	}
	running, err := body.running()
	if err != nil {
		return err
	}
	// A core that no `adam run` holds is not followed: nothing tells when it is over.
	if !running {
		return notRunning(body)
	}
	return a.withCore(rest[0], func(c *client) error {
		place := *after
		if keep {
			held, err := lock(body.cursorLock(), syscall.LOCK_EX)
			if errors.Is(err, errLocked) {
				return errors.New("another `adam events` follows this body; give --after to read beside it")
			}
			if err != nil {
				return err
			}
			defer held.Close()
			if place, err = readCursor(body.cursor()); err != nil {
				return err
			}
		}
		unkept := false
		keepPlace := func() {
			if !keep {
				return
			}
			// What can be shown is shown, also when the place cannot be written, as on a full disk.
			err := writeCursor(body.cursor(), place)
			if err != nil && !unkept {
				a.report("%v; the events go on, and a later `adam events` may show some again", err)
			}
			unkept = err != nil
		}
		for {
			err := a.follow(ctx, c, *asJSON, &place, keepPlace)
			if ctx.Err() != nil {
				return nil
			}
			// The stream ends only with the connection, however that is told.
			if !unanswered(err) && !errors.Is(err, io.EOF) {
				return plain(err)
			}
			// It goes on when the core is back.
			running, lockErr := body.running()
			if lockErr != nil {
				return lockErr
			}
			if !running {
				return nil
			}
			select {
			case <-ctx.Done():
				return nil
			case <-time.After(200 * time.Millisecond):
			}
		}
	})
}

// follow shows one stream of events. Each is shown before the place behind it is kept, so a
// follower that is killed shows at most that one again and loses none.
func (a App) follow(ctx context.Context, c *client, asJSON bool, place *uint64, kept func()) error {
	stream, err := c.body.ReadEvents(ctx, &bodyv1alpha1.ReadEventsRequest{After: *place})
	if err != nil {
		return err
	}
	for {
		response, err := stream.Recv()
		if err != nil {
			return err
		}
		next := *place
		switch message := response.GetMessage().(type) {
		case *bodyv1alpha1.ReadEventsResponse_Event:
			next = message.Event.GetId()
			// The core sends none twice; this holds the promise to the person when one does.
			if next <= *place {
				continue
			}
			if asJSON {
				line, err := protojson.MarshalOptions{UseProtoNames: true}.Marshal(message.Event)
				if err != nil {
					return fmt.Errorf("encode an event: %w", err)
				}
				if _, err := fmt.Fprintln(a.Stdout, escapeControls(line)); err != nil {
					return err
				}
			} else if err := writeEvent(a.Stdout, message.Event); err != nil {
				return err
			}
		case *bodyv1alpha1.ReadEventsResponse_Expired:
			next = message.Expired.GetAfter()
			fmt.Fprintf(a.Stderr, "adam: the events after %d are kept no more; they go on after %d\n", *place, next)
			writeStatus(a.Stderr, "the body now", message.Expired.GetStatus())
		default:
			return errors.New("the core sent a message of the events that this command line does not know")
		}
		*place = next
		kept()
	}
}

func readCursor(path string) (uint64, error) {
	text, err := os.ReadFile(path)
	if errors.Is(err, fs.ErrNotExist) {
		return 0, nil
	}
	if err != nil {
		return 0, fmt.Errorf("read the kept place: %w", err)
	}
	place, err := strconv.ParseUint(strings.TrimSpace(string(text)), 10, 64)
	if err != nil {
		return 0, fmt.Errorf("the kept place in %s is not a number; delete the file to read from the oldest event", path)
	}
	return place, nil
}

// writeCursor replaces the file, so that it holds a whole number at any moment.
func writeCursor(path string, place uint64) error {
	next := path + ".new"
	if err := os.WriteFile(next, []byte(strconv.FormatUint(place, 10)+"\n"), 0o600); err != nil {
		return fmt.Errorf("keep the place: %w", err)
	}
	if err := os.Rename(next, path); err != nil {
		return fmt.Errorf("keep the place: %w", err)
	}
	return nil
}
