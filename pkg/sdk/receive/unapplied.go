package receive

import corev1alpha1 "github.com/garamsh/adam/pkg/sdk/contract/adam/core/v1alpha1"

const (
	// mostUnapplied is the most bytes that one connection may have to apply, over all its outputs. The
	// core counts the same way, so that it never sends what the receiver does not take.
	mostUnapplied = 8 << 20
	// besideData is what a piece counts beside its data, so that many small ones are bounded too.
	besideData = 256
)

func sizeOf(piece *corev1alpha1.Piece) int { return len(piece.GetData()) + besideData }

// unapplied is what came of one output and is not applied.
type unapplied struct {
	pieces []sized
	bytes  int
}

// sized is where a piece ends, and what it counts.
type sized struct {
	end   uint64
	bytes int
}

// came adds a piece, the one after those before it.
func (u *unapplied) came(piece *corev1alpha1.Piece) {
	u.pieces = append(u.pieces, sized{end: piece.GetNextPosition(), bytes: sizeOf(piece)})
	u.bytes += sizeOf(piece)
}

// applied says that the output is applied as far as here.
func (u *unapplied) applied(position uint64) {
	for len(u.pieces) > 0 && u.pieces[0].end <= position {
		u.bytes -= u.pieces[0].bytes
		u.pieces = u.pieces[1:]
	}
}

// unapplied returns how many bytes this connection has to apply, over all its outputs.
func (r *Receiver) unapplied() int {
	bytes := 0
	for _, o := range r.outputs {
		bytes += o.unapplied.bytes
	}
	return bytes
}
