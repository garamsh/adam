package voice

import "context"

// API opens conversations with a model that hears and speaks.
type API interface {
	// Open returns a conversation that is set up, or a *Failure.
	Open(ctx context.Context, setup Setup) (Conversation, error)
}

// Setup is what a conversation begins with.
type Setup struct {
	Model        string
	Instructions string
	// MaxAnswerTokens is the most tokens of one answer.
	MaxAnswerTokens uint32
}

// Conversation is one conversation. The model begins an answer by itself when the person stops
// talking, and stops its answer by itself when the person begins to talk.
type Conversation interface {
	// Next returns the next thing the API says, or a *Failure when the conversation is over. It is
	// for one goroutine, and Send for one other.
	Next(ctx context.Context) (Event, error)
	Send(ctx context.Context, command Command) error
	Close()
}

// Event is what the API says.
type Event interface{ event() }

// SpeechBegan says that the person began to talk.
type SpeechBegan struct{}

// SpeechEnded says that the person stopped talking.
type SpeechEnded struct{}

// AnswerBegan says that the model begins an answer. One is over before the next one begins.
type AnswerBegan struct{ Answer string }

// AnswerSound is sound of an answer, which goes on where the one before of the same item and part
// ended.
type AnswerSound struct {
	Answer  string
	Item    string
	Part    int
	Samples []byte
}

// SoundEnded says that no more sound of this item and part comes.
type SoundEnded struct {
	Answer string
	Item   string
	Part   int
}

// AnswerEnded says that an answer is over.
type AnswerEnded struct {
	Answer  string
	Outcome Outcome
	// Reason is why it failed, without the provider's own words.
	Reason string
	// Use is what it used, or nil when the API does not say.
	Use *Use
}

// Refused says that the API did not take a command. The conversation goes on.
type Refused struct {
	// Answer says that the command was an Answer.
	Answer bool
	// Reason is why, without the provider's own words.
	Reason string
}

func (SpeechBegan) event() {}
func (SpeechEnded) event() {}
func (AnswerBegan) event() {}
func (AnswerSound) event() {}
func (SoundEnded) event()  {}
func (AnswerEnded) event() {}
func (Refused) event()     {}

// Outcome is how an answer ended.
type Outcome int

const (
	// OutcomeDone is an answer that is whole, or as long as it may be.
	OutcomeDone Outcome = iota
	// OutcomeStopped is one that the person or the brain stopped.
	OutcomeStopped
	// OutcomeFailed is one that the model did not give.
	OutcomeFailed
)

// Use is the tokens of one answer.
type Use struct {
	Input     uint64
	CacheRead uint64
	Output    uint64
}

// Command is what the brain tells the API.
type Command interface{ command() }

// Heard is sound of the microphone, which goes on where the one before ended.
type Heard struct{ Samples []byte }

// Said is something that was said to the model in text. It answers with Answer only.
type Said struct{ Text string }

// Answer asks for an answer. It is refused while the model gives one.
type Answer struct{}

// StopAnswer stops an answer.
type StopAnswer struct{ Answer string }

// CutOff says that no more than this was heard of an item, so that the model does not go on from
// words that nobody heard.
type CutOff struct {
	Item    string
	Part    int
	HeardMs uint64
}

// Forget drops what was heard and not answered yet.
type Forget struct{}

func (Heard) command()      {}
func (Said) command()       {}
func (Answer) command()     {}
func (StopAnswer) command() {}
func (CutOff) command()     {}
func (Forget) command()     {}

// FailureKind says what to do about a failure of the API.
type FailureKind int

const (
	// FailureRetry may go away by itself.
	FailureRetry FailureKind = iota
	// FailureNeedsPerson is a refused key, address or model: a person has to change something.
	FailureNeedsPerson
)

// Failure is why there is no conversation. Its reason is told to the host: it holds no word of the
// provider, which may name the key.
type Failure struct {
	Kind   FailureKind
	Reason string
}

func (f *Failure) Error() string { return f.Reason }
