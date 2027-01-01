// Package anthropic asks a model of Anthropic's Messages API for the brain.
package anthropic

import (
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"net/http"
	"strconv"
	"strings"
	"time"

	sdk "github.com/anthropics/anthropic-sdk-go/v2"
	"github.com/anthropics/anthropic-sdk-go/v2/option"
	"github.com/anthropics/anthropic-sdk-go/v2/packages/param"

	"github.com/garamsh/adam/internal/brain"
	"github.com/garamsh/adam/internal/modelapi"
)

// Provider is the name under which a spec lists the models of this package.
const Provider = "anthropic"

type provider struct {
	client sdk.Client
}

// NewProvider returns the adapter. The requests go through httpClient, to baseURL when it is not
// empty. The library retries nothing and reads nothing from the environment.
func NewProvider(key string, httpClient *http.Client, baseURL string) brain.Provider {
	options := []option.RequestOption{
		option.WithoutEnvironmentDefaults(),
		option.WithAPIKey(key),
		option.WithHTTPClient(modelapi.WithoutRedirects(httpClient)),
		option.WithMaxRetries(0),
	}
	if baseURL != "" {
		options = append(options, option.WithBaseURL(baseURL))
	}
	return &provider{client: sdk.NewClient(options...)}
}

func (p *provider) Answer(ctx context.Context, request brain.Request, alive func()) (brain.Answer, error) {
	params, err := paramsOf(request)
	if err != nil {
		return brain.Answer{}, &brain.Failure{Kind: brain.FailureRejected, Reason: "the log holds an answer that cannot be sent back"}
	}
	stream := p.client.Messages.NewStreaming(ctx, params)
	defer func() { _ = stream.Close() }()
	message := sdk.Message{}
	whole := false
	for stream.Next() {
		alive()
		event := stream.Current()
		if err := message.Accumulate(event); err != nil {
			return brain.Answer{Usage: usageOf(message)}, &brain.Failure{Kind: brain.FailureUnreadable, Reason: "the stream cannot be read"}
		}
		whole = whole || event.Type == "message_stop"
	}
	if err := stream.Err(); err != nil {
		return brain.Answer{Usage: usageOf(message)}, p.failure(ctx, err, request, params)
	}
	if !whole {
		return brain.Answer{Usage: usageOf(message)}, &brain.Failure{Kind: brain.FailureRetry, Reason: "the stream broke off"}
	}
	return answerOf(message)
}

func paramsOf(request brain.Request) (sdk.MessageNewParams, error) {
	params := sdk.MessageNewParams{
		Model:        sdk.Model(request.Model),
		MaxTokens:    int64(request.MaxTokens),
		CacheControl: sdk.NewCacheControlEphemeralParam(),
	}
	if request.System != "" {
		params.System = []sdk.TextBlockParam{{Text: request.System, CacheControl: sdk.NewCacheControlEphemeralParam()}}
	}
	for _, tool := range request.Tools {
		params.Tools = append(params.Tools, sdk.ToolUnionParam{OfTool: &sdk.ToolParam{
			Name:        tool.Name,
			Description: sdk.String(tool.Description),
			InputSchema: param.Override[sdk.ToolInputSchemaParam](tool.Schema),
		}})
	}
	for _, turn := range request.Turns {
		message, err := messageOf(turn)
		if err != nil {
			return params, err
		}
		params.Messages = append(params.Messages, message)
	}
	return params, nil
}

func messageOf(turn brain.Turn) (sdk.MessageParam, error) {
	if turn.Role == brain.RoleAssistant {
		if turn.Raw != nil {
			message := sdk.Message{}
			if err := json.Unmarshal(turn.Raw, &message); err != nil {
				return sdk.MessageParam{}, fmt.Errorf("decode an answer: %w", err)
			}
			return message.ToParam(), nil
		}
		var blocks []sdk.ContentBlockParamUnion
		if turn.Text != "" {
			blocks = append(blocks, sdk.NewTextBlock(turn.Text))
		}
		for _, call := range turn.Calls {
			blocks = append(blocks, sdk.NewToolUseBlock(call.ID, call.Input, call.Name))
		}
		return sdk.NewAssistantMessage(blocks...), nil
	}
	blocks := make([]sdk.ContentBlockParamUnion, 0, len(turn.Blocks))
	for _, block := range turn.Blocks {
		text := block.Text
		if strings.TrimSpace(text) == "" {
			text = "(nothing)"
		}
		if block.CallID != "" {
			blocks = append(blocks, sdk.NewToolResultBlock(block.CallID, text, block.IsError))
		} else {
			blocks = append(blocks, sdk.NewTextBlock(text))
		}
	}
	return sdk.NewUserMessage(blocks...), nil
}

func answerOf(message sdk.Message) (brain.Answer, error) {
	answer := brain.Answer{Raw: json.RawMessage(message.RawJSON()), Usage: usageOf(message)}
	switch message.StopReason {
	case sdk.StopReasonEndTurn, sdk.StopReasonToolUse, sdk.StopReasonStopSequence:
		answer.Stop = brain.StopDone
	case sdk.StopReasonMaxTokens, sdk.StopReasonModelContextWindowExceeded:
		answer.Stop = brain.StopCutOff
	case sdk.StopReasonRefusal:
		answer.Stop = brain.StopRefused
	default:
		return brain.Answer{Usage: answer.Usage}, &brain.Failure{Kind: brain.FailureUnreadable, Reason: "the answer ended for a reason that is not known"}
	}
	var texts []string
	for _, block := range message.Content {
		switch variant := block.AsAny().(type) {
		case sdk.TextBlock:
			texts = append(texts, variant.Text)
		case sdk.ToolUseBlock:
			answer.Calls = append(answer.Calls, brain.Call{ID: variant.ID, Name: variant.Name, Input: json.RawMessage(variant.JSON.Input.Raw())})
		}
	}
	answer.Text = strings.Join(texts, "")
	return answer, nil
}

func usageOf(message sdk.Message) brain.Usage {
	u := message.Usage
	return brain.Usage{
		Input:      uint64(u.InputTokens),
		CacheWrite: uint64(u.CacheCreationInputTokens),
		CacheRead:  uint64(u.CacheReadInputTokens),
		Output:     uint64(u.OutputTokens),
	}
}

// failure says what to do about an error of the library. Its reason is made of the status and the
// type alone: what the provider says in words may name the key.
func (p *provider) failure(ctx context.Context, err error, request brain.Request, params sdk.MessageNewParams) error {
	if errors.Is(err, modelapi.ErrGatewayRefused) {
		return &brain.Failure{Kind: brain.FailureBlocked, Reason: "the box's gateway blocked the model's address: look at the hosts and private_hosts of the brain's box"}
	}
	var apiErr *sdk.Error
	if !errors.As(err, &apiErr) {
		// No connection, a time-out or a stream that broke off.
		return &brain.Failure{Kind: brain.FailureRetry, Reason: "the API cannot be reached"}
	}
	status, errorType := apiErr.StatusCode, string(apiErr.Type())
	failure := &brain.Failure{Kind: brain.FailureRejected, Cause: causeOf(apiErr), Reason: fmt.Sprintf("status %d %s", status, errorType)}
	var header http.Header
	if apiErr.Response != nil {
		header = apiErr.Response.Header
	}
	retry := status == http.StatusRequestTimeout || status == http.StatusConflict ||
		status == http.StatusTooManyRequests || status >= http.StatusInternalServerError
	// An error inside a stream comes after a status of success: its type says what it is.
	if status < http.StatusBadRequest {
		retry = errorType == "overloaded_error" || errorType == "api_error" || errorType == "rate_limit_error" || errorType == "timeout_error"
	}
	if spendLimitReached(apiErr) {
		retry = false
	}
	// The provider's word on whether to retry wins.
	switch header.Get("x-should-retry") {
	case "true":
		retry = true
	case "false":
		retry = false
	}
	switch {
	case retry:
		failure.Kind, failure.RetryAfter = brain.FailureRetry, retryAfter(header)
	case keyRefused(apiErr):
		failure.Kind, failure.Reason = brain.FailureKey, fmt.Sprintf("the key was refused (status %d)", status)
	case status == http.StatusRequestEntityTooLarge:
		failure.Kind = brain.FailureTooLong
	case status == http.StatusBadRequest && p.tooLong(ctx, request, params):
		failure.Kind = brain.FailureTooLong
	}
	return failure
}

// causeOf is what the status, the type and the code of an error tell apart. Its words are not read.
func causeOf(err *sdk.Error) brain.Cause {
	switch {
	case keyRefused(err):
		return brain.CauseKey
	case err.StatusCode == http.StatusPaymentRequired, err.Type() == sdk.ErrorTypeBillingError:
		return brain.CauseBalance
	case err.StatusCode == http.StatusTooManyRequests, err.Type() == sdk.ErrorTypeRateLimitError, spendLimitReached(err):
		return brain.CauseLimit
	}
	return brain.CauseOther
}

// keyRefused goes by the type before the status 403: an API that relays others also gives 403 for what
// they refuse to answer, with the type of a request that cannot be answered.
func keyRefused(err *sdk.Error) bool {
	switch err.Type() {
	case sdk.ErrorTypeAuthenticationError, sdk.ErrorTypePermissionError:
		return true
	case sdk.ErrorTypeInvalidRequestError, sdk.ErrorTypeBillingError, sdk.ErrorTypeRateLimitError:
		return err.StatusCode == http.StatusUnauthorized
	}
	return err.StatusCode == http.StatusUnauthorized || err.StatusCode == http.StatusForbidden
}

func spendLimitReached(err *sdk.Error) bool {
	return strings.HasSuffix(string(err.ErrorCode()), "spend_limit_reached")
}

// tooLong counts the tokens of a request that was refused. The words of an error are not matched.
func (p *provider) tooLong(ctx context.Context, request brain.Request, params sdk.MessageNewParams) bool {
	count := sdk.MessageCountTokensParams{Model: params.Model, Messages: params.Messages}
	if len(params.System) > 0 {
		count.System = sdk.MessageCountTokensParamsSystemUnion{OfTextBlockArray: params.System}
	}
	for _, tool := range params.Tools {
		count.Tools = append(count.Tools, sdk.MessageCountTokensToolUnionParam{OfTool: tool.OfTool})
	}
	counted, err := p.client.Messages.CountTokens(ctx, count)
	// A request too long to be counted is too long to be answered.
	var apiErr *sdk.Error
	if errors.As(err, &apiErr) {
		return apiErr.StatusCode == http.StatusRequestEntityTooLarge
	}
	return err == nil && request.Window > 0 && int(counted.InputTokens) > request.Window-request.MaxTokens
}

func retryAfter(header http.Header) time.Duration {
	if ms, err := strconv.ParseFloat(header.Get("retry-after-ms"), 64); err == nil && ms > 0 {
		return time.Duration(ms * float64(time.Millisecond))
	}
	value := header.Get("retry-after")
	if seconds, err := strconv.ParseFloat(value, 64); err == nil && seconds > 0 {
		return time.Duration(seconds * float64(time.Second))
	}
	if at, err := http.ParseTime(value); err == nil {
		return max(time.Until(at), 0)
	}
	return 0
}
