package socket

import (
	"log/slog"
	"net"
	"os"
	"sync"
	"time"

	"google.golang.org/protobuf/proto"

	"github.com/garamsh/adam/pkg/sdk/descriptor"
)

// writeWithin is how long the other side may take to read a message. One that does not read has the
// connection closed, and asks for everything again when it comes back.
const writeWithin = 10 * time.Second

// peer is the other side of a connection.
type peer struct {
	conn *net.UnixConn
	log  *slog.Logger

	mu sync.Mutex
	// answering is set while an answer has to go before the events it leads to.
	answering bool
	events    []proto.Message
}

// answer calls work and sends what it returns before any event that comes while it works.
func (p *peer) answer(work func() proto.Message) {
	p.mu.Lock()
	p.answering = true
	p.mu.Unlock()
	m := work()
	p.mu.Lock()
	defer p.mu.Unlock()
	p.send(m)
	for _, event := range p.events {
		p.send(event)
	}
	p.answering, p.events = false, nil
}

// reply sends the answer to a request at once, also while another request is answered. The caller still
// owns the files.
func (p *peer) reply(m proto.Message, files ...*os.File) {
	p.mu.Lock()
	defer p.mu.Unlock()
	p.send(m, files...)
}

// tell sends an event, behind the answer that is worked on.
func (p *peer) tell(m proto.Message) {
	p.mu.Lock()
	defer p.mu.Unlock()
	if p.answering {
		p.events = append(p.events, m)
		return
	}
	p.send(m)
}

// send writes a message. The caller holds mu.
func (p *peer) send(m proto.Message, files ...*os.File) {
	if m == nil {
		return
	}
	err := p.conn.SetWriteDeadline(time.Now().Add(writeWithin))
	if err == nil {
		err = descriptor.Write(p.conn, m, files...)
	}
	if err != nil {
		// The reader of the connection sees its end and speaks for it.
		p.log.Warn("a message did not go out", "error", err)
		_ = p.conn.Close()
	}
}

func closeAll(files []*os.File) {
	for _, f := range files {
		_ = f.Close()
	}
}
