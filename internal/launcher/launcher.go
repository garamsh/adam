package launcher

import (
	"errors"
	"fmt"
	"log/slog"
	"path/filepath"
	"regexp"
	"time"

	"github.com/garamsh/adam/internal/launcher/box"
	corev1alpha1 "github.com/garamsh/adam/pkg/sdk/contract/adam/core/v1alpha1"
	launcherv1alpha1 "github.com/garamsh/adam/pkg/sdk/contract/adam/launcher/v1alpha1"
)

// Errors a caller tells apart.
var (
	// ErrBoxExists is returned for a box whose name was used before.
	ErrBoxExists = box.ErrExists
	// ErrNoConnection is returned to a call about command boxes when no plugin runs that may open them.
	ErrNoConnection = errors.New("no plugin runs that may open boxes")
)

// Config is what the launcher of one body is given.
type Config struct {
	// Folder is the body's. The folder above it holds the folders of all bodies on the machine.
	Folder string
	// Secrets are the values it was started with: each brain's key and each secret of a box, by name.
	Secrets map[string][]byte
	// Maker makes boxes.
	Maker *box.Maker
	// Gateway is the body's own. Nil: a box that names hosts does not start.
	Gateway Gateway
	// Parent is the process of the command line that started the launcher. 0: nobody is known.
	Parent int
	// MaxBoxes is how many boxes of commands run at the same time. 0: DefaultMaxBoxes.
	MaxBoxes int
	// MaxOutput is how many bytes the outputs of commands that are not forgotten may have before no new
	// command starts. 0: DefaultMaxOutput.
	MaxOutput int64
	// KeptFor is how long the name and the output of a forgotten command stay. 0: DefaultKeptFor.
	KeptFor time.Duration
	// Log gets what a person has to know.
	Log *slog.Logger
}

// What a Config says that does not say it.
const (
	DefaultMaxBoxes  = 64
	DefaultMaxOutput = 2 << 30
	DefaultKeptFor   = 7 * 24 * time.Hour
)

// Events is told what happens by itself. Its methods do not block for long.
type Events interface {
	// PluginEnded is called once none of a plugin's processes is left.
	PluginEnded(*launcherv1alpha1.PluginEnded)
	// BoxChanged is called when a command starts and when it ends.
	BoxChanged(*launcherv1alpha1.BoxState)
}

// Where a box finds what the launcher puts there.
const (
	runFolder     = "/run/adam"
	homeTarget    = "/home/agent"
	outputsTarget = runFolder + "/outputs"
	gatewayTarget = runFolder + "/gateway"
	boxesTarget   = runFolder + "/boxes"
	caTarget      = runFolder + "/ca.pem"
	stopTarget    = runFolder + "/stop"
	// SocketsTarget is the folder with the sockets that the spec names, each under its name.
	SocketsTarget = runFolder + "/sockets"
)

// BoxesSocket is the name of the socket on which the launcher opens boxes.
const BoxesSocket = "boxes.sock"

// folders are the places in the body's folder.
type folders struct {
	body string
}

func (f folders) launcher() string  { return filepath.Join(f.body, "launcher") }
func (f folders) lock() string      { return filepath.Join(f.launcher(), "lock") }
func (f folders) mark() string      { return filepath.Join(f.launcher(), "mark") }
func (f folders) agent() string     { return filepath.Join(f.launcher(), "agent") }
func (f folders) home() string      { return filepath.Join(f.agent(), "home") }
func (f folders) made() string      { return filepath.Join(f.agent(), "folder") }
func (f folders) madeID() string    { return filepath.Join(f.agent(), "folder-id") }
func (f folders) outputs() string   { return filepath.Join(f.launcher(), "outputs") }
func (f folders) boxes() string     { return filepath.Join(f.launcher(), "boxes") }
func (f folders) forgotten() string { return filepath.Join(f.launcher(), "forgotten") }
func (f folders) plugins() string   { return filepath.Join(f.launcher(), "plugins") }
func (f folders) programs() string  { return filepath.Join(f.launcher(), "programs") }
func (f folders) door() string      { return filepath.Join(f.launcher(), "door") }
func (f folders) logs() string      { return filepath.Join(f.body, "logs") }

// BoxesSocketPath is where the launcher of the body in folder listens for the connection that may
// open boxes.
func BoxesSocketPath(folder string) string {
	return filepath.Join(folders{folder}.door(), BoxesSocket)
}

var (
	pluginName   = regexp.MustCompile(`^[a-z0-9][a-z0-9-]{0,63}$`)
	instanceName = regexp.MustCompile(`^[A-Za-z0-9][A-Za-z0-9._-]{0,63}$`)
	keyPrefix    = regexp.MustCompile(`^[a-z0-9]{12}-$`)
	repeatKey    = regexp.MustCompile(`^[a-z0-9-]{1,64}$`)
	secretName   = regexp.MustCompile(`^[a-z0-9-]{1,64}$`)
)

// IsPluginName says whether a plugin may have this name.
func IsPluginName(name string) bool {
	return pluginName.MatchString(name) && name != "core" && name != "launcher" && name != "host"
}

// processEnd translates the end of a program.
func processEnd(state box.State) *corev1alpha1.ProcessEnd {
	if state.Phase == box.Ended {
		switch state.End.How {
		case box.Exited:
			return &corev1alpha1.ProcessEnd{How: &corev1alpha1.ProcessEnd_ExitStatus{ExitStatus: state.End.Code}}
		case box.Signalled:
			return &corev1alpha1.ProcessEnd{How: &corev1alpha1.ProcessEnd_Signal{Signal: state.End.Code}}
		case box.Lost:
		}
	}
	return lost()
}

func lost() *corev1alpha1.ProcessEnd {
	return &corev1alpha1.ProcessEnd{How: &corev1alpha1.ProcessEnd_Lost{Lost: &corev1alpha1.Lost{}}}
}

// unsaid is a panic for a value that the switch above it should have known.
func unsaid(what string, value any) string { return fmt.Sprintf("%s %v is not known", what, value) }
