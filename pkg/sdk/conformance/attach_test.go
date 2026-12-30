//go:build unix

package conformance_test

import (
	"context"
	"testing"
	"time"

	"github.com/stretchr/testify/assert"
	"github.com/stretchr/testify/require"
	"google.golang.org/grpc/codes"
	"google.golang.org/grpc/status"

	"github.com/garamsh/adam/pkg/sdk/attach"
	"github.com/garamsh/adam/pkg/sdk/conformance"
	bodyv1alpha1 "github.com/garamsh/adam/pkg/sdk/contract/adam/body/v1alpha1"
	pluginv1alpha1 "github.com/garamsh/adam/pkg/sdk/contract/adam/plugin/v1alpha1"
	"github.com/garamsh/adam/pkg/sdk/plugin"
)

// hostConnection starts a body whose brain works with the devices of the host connection "phone".
func hostConnection(t *testing.T) (body string, host bodyv1alpha1.BodyServiceClient) {
	t.Helper()
	body, _ = folders(t)
	conformance.StartFake(t, "body", body)
	host = dial(t, body)
	configure(t, host, &bodyv1alpha1.Spec{
		Name: "example",
		Plugins: []*bodyv1alpha1.Plugin{{
			Name: "mind", Program: program(t, conformance.Program(t), "fake", "plugin", "brain"),
			Role: &bodyv1alpha1.Plugin_Brain{Brain: &bodyv1alpha1.Brain{}},
		}},
		HostConnections: []*bodyv1alpha1.HostConnection{{Name: "phone", Reach: pluginv1alpha1.Reach_REACH_ELSEWHERE}},
		Routes:          []*bodyv1alpha1.Route{{Connection: "phone", Brain: "mind"}},
	})
	return body, host
}

func open(t *testing.T, body, connection string) *attach.Attachment {
	t.Helper()
	attachment, err := attach.Open(t.Context(), dial(t, body), dial(t, body), connection)
	require.NoError(t, err)
	return attachment
}

// wait waits for the end of an attachment, but not for ever.
func wait(t *testing.T, attachment *attach.Attachment) error {
	t.Helper()
	over := make(chan error, 1)
	go func() { over <- attachment.Wait() }()
	select {
	case err := <-over:
		return err
	case <-time.After(10 * time.Second):
		require.Fail(t, "the attachment is not over")
		return nil
	}
}

func TestOpen_ABrainUsesADeviceOfAHostInGo(t *testing.T) {
	body, host := hostConnection(t)
	attachment := open(t, body, "phone")
	session, err := openSession(attachment.Main, attachment.Halt, toolsKind)
	require.NoError(t, err)
	served := make(chan error, 1)
	go func() { served <- serveTools(session, "phone", "") }()

	say(t, host, `call echo {"a":1}`)
	assert.Equal(t, "done\nanswer: {\"a\":1}", said(t, host, "done"))

	require.NoError(t, session.Close())
	require.ErrorIs(t, wait(t, attachment), attach.ErrClosed)
	require.ErrorIs(t, <-served, plugin.ErrCoreLost)
}

func TestOpen_WhatAHostReportsBeforeItClosesArrives(t *testing.T) {
	body, host := hostConnection(t)
	attachment := open(t, body, "phone")
	session, err := openSession(attachment.Main, attachment.Halt, toolsKind)
	require.NoError(t, err)
	require.NoError(t, session.Register(&pluginv1alpha1.RegisterUnit{
		Unit:    "phone",
		Reach:   pluginv1alpha1.Reach_REACH_ELSEWHERE,
		Devices: []*pluginv1alpha1.DeviceOffer{{Name: "phone.tools", Kind: session.Kind(toolsKind)}},
	}))
	for {
		event, err := session.Next(t.Context())
		require.NoError(t, err)
		if registered := event.Message.GetUnitRegistered(); registered != nil {
			c := &tools{session: session}
			require.NoError(t, c.tellList(registered.GetDeviceNumbers()[0]))
			say(t, host, "call echo {}")
		}
		if event.Action != nil {
			require.NoError(t, session.Report(&pluginv1alpha1.ActionReport{
				RepeatKey: event.Action.RepeatKey, Sending: event.Action.Sending,
				Report: &pluginv1alpha1.ActionReport_Ended{Ended: answer("last words", false)},
			}))
			break
		}
	}
	require.NoError(t, session.Close())

	assert.Equal(t, "done\nanswer: last words", said(t, host, "done"))
	require.ErrorIs(t, wait(t, attachment), attach.ErrClosed)
}

func TestOpen_AConnectionThatTheSpecDoesNotNameIsRefused(t *testing.T) {
	body, _ := hostConnection(t)
	attachment := open(t, body, "tablet")
	err := wait(t, attachment)
	assert.Equal(t, codes.FailedPrecondition, status.Code(err), "%v", err)
	_, err = openSession(attachment.Main, attachment.Halt, toolsKind)
	require.ErrorIs(t, err, plugin.ErrCoreLost)
}

func TestOpen_ANewerAttachmentTakesThePlace(t *testing.T) {
	body, _ := hostConnection(t)
	older := open(t, body, "phone")
	session, err := openSession(older.Main, older.Halt, toolsKind)
	require.NoError(t, err)
	defer session.Close()

	newer := open(t, body, "phone")
	second, err := openSession(newer.Main, newer.Halt, toolsKind)
	require.NoError(t, err)
	defer second.Close()
	assert.Equal(t, codes.Aborted, status.Code(wait(t, older)))
}

func TestOpen_TheContextEndsIt(t *testing.T) {
	body, _ := hostConnection(t)
	ctx, cancel := context.WithCancel(t.Context())
	attachment, err := attach.Open(ctx, dial(t, body), dial(t, body), "phone")
	require.NoError(t, err)
	session, err := openSession(attachment.Main, attachment.Halt, toolsKind)
	require.NoError(t, err)
	defer session.Close()
	cancel()
	assert.Equal(t, codes.Canceled, status.Code(wait(t, attachment)))
	_, err = session.Next(t.Context())
	require.ErrorIs(t, err, plugin.ErrCoreLost)
}
