package openai

import "strings"

// askedForAnswer is the event_id of a response.create. An error names the event it is about.
const askedForAnswer = "answer"

type clientEvent struct {
	Type    string `json:"type"`
	EventID string `json:"event_id,omitempty"`
}

type sessionUpdate struct {
	Type    string       `json:"type"`
	Session sessionSetup `json:"session"`
}

type sessionSetup struct {
	Type             string   `json:"type"`
	OutputModalities []string `json:"output_modalities"`
	Instructions     string   `json:"instructions"`
	// MaxOutputTokens is a number or "inf".
	MaxOutputTokens any        `json:"max_output_tokens"`
	Audio           audioSetup `json:"audio"`
}

type audioSetup struct {
	Input  inputSetup  `json:"input"`
	Output outputSetup `json:"output"`
}

type inputSetup struct {
	Format        soundFormat   `json:"format"`
	TurnDetection turnDetection `json:"turn_detection"`
}

type outputSetup struct {
	Format soundFormat `json:"format"`
}

type soundFormat struct {
	Type string `json:"type"`
	Rate int    `json:"rate"`
}

type turnDetection struct {
	Type              string `json:"type"`
	CreateResponse    bool   `json:"create_response"`
	InterruptResponse bool   `json:"interrupt_response"`
}

type appendAudio struct {
	Type  string `json:"type"`
	Audio []byte `json:"audio"`
}

type createItem struct {
	Type string `json:"type"`
	Item item   `json:"item"`
}

type item struct {
	Type    string    `json:"type"`
	Role    string    `json:"role"`
	Content []content `json:"content"`
}

type content struct {
	Type string `json:"type"`
	Text string `json:"text"`
}

type truncateItem struct {
	Type         string `json:"type"`
	ItemID       string `json:"item_id"`
	ContentIndex int    `json:"content_index"`
	AudioEndMs   uint64 `json:"audio_end_ms"`
}

type cancelResponse struct {
	Type       string `json:"type"`
	ResponseID string `json:"response_id"`
}

// serverEvent holds what the brain reads of the events of the API.
type serverEvent struct {
	Type         string   `json:"type"`
	Error        apiError `json:"error"`
	Response     response `json:"response"`
	ResponseID   string   `json:"response_id"`
	ItemID       string   `json:"item_id"`
	ContentIndex int      `json:"content_index"`
	// Delta is sound in base64, or text.
	Delta string `json:"delta"`
}

type response struct {
	ID            string `json:"id"`
	Status        string `json:"status"`
	StatusDetails struct {
		Error apiError `json:"error"`
	} `json:"status_details"`
	Usage *usage `json:"usage"`
}

type usage struct {
	InputTokens       uint64 `json:"input_tokens"`
	OutputTokens      uint64 `json:"output_tokens"`
	InputTokenDetails struct {
		CachedTokens uint64 `json:"cached_tokens"`
	} `json:"input_token_details"`
}

type apiError struct {
	Type    string `json:"type"`
	Code    string `json:"code"`
	EventID string `json:"event_id"`
}

// reason names the error without the API's own words: a type or a code that is no plain word is left
// out.
func (e *apiError) reason() string {
	var words []string
	for _, word := range []string{e.Type, e.Code} {
		if word != "" && len(word) <= 64 && strings.Trim(word, "abcdefghijklmnopqrstuvwxyz_") == "" {
			words = append(words, word)
		}
	}
	if len(words) == 0 {
		return "an error without a known name"
	}
	return strings.Join(words, " ")
}
