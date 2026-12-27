//go:build unix

package files

import (
	"bytes"
	"crypto/sha256"
	"errors"
	"fmt"
	"io"
	"os"
	"path"
	"time"

	"golang.org/x/sys/unix"

	filesv1alpha1 "github.com/garamsh/adam/pkg/sdk/contract/adam/files/v1alpha1"
)

// tries is how often a file that changes while it is read is read again.
const tries = 5

// tick is more than the time between two stamps that a kernel gives to changes. Two changes within one
// may have the same stamp.
const tick = 12 * time.Millisecond

// seen is what a file was when its digest was made.
type seen struct {
	digest []byte
	info   unix.Stat_t
}

// same reports whether nothing changed the file since.
func (s seen) same(info unix.Stat_t) bool {
	return s.info.Dev == info.Dev && s.info.Ino == info.Ino && s.info.Size == info.Size && changed(s.info) == changed(info)
}

// readFile reads a part of a file and the digest of the whole, both from one read of it. A change that
// begins during the read is seen by the stamp, and the file is read again. One write that was under way
// before may be seen halfway: a kernel stamps a write when it begins, not while it copies. Each of beside
// gets what is read, as it is read.
func readFile(dir *os.File, name string, offset, most uint64, beside ...io.Writer) (seen, []byte, error) {
	for range tries {
		file, info, err := openFile(dir, name)
		if err != nil {
			return seen{}, nil, err
		}
		if settled, err := settle(file, info); err != nil || !settled {
			if err = errors.Join(err, file.Close()); err != nil {
				return seen{}, nil, err
			}
			continue
		}
		part := &window{skip: offset, room: most}
		hash := sha256.New()
		_, err = io.Copy(io.MultiWriter(append(beside, hash, part)...), file)
		var after unix.Stat_t
		err = errors.Join(err, unix.Fstat(int(file.Fd()), &after), file.Close())
		if err != nil {
			return seen{}, nil, err
		}
		s := seen{digest: hash.Sum(nil), info: info}
		if s.same(after) {
			return s, part.kept, nil
		}
	}
	return seen{}, nil, failed(filesv1alpha1.FailureReason_FAILURE_REASON_UNSPECIFIED, "%s is being changed all the time", path.Join(dir.Name(), name))
}

// settle waits until a change from now on gives a file another stamp than it has. It returns false when
// the file changed meanwhile.
func settle(file *os.File, info unix.Stat_t) (bool, error) {
	stamp := changed(info)
	if time.Since(time.Unix(stamp.Unix())) >= tick {
		return true, nil
	}
	time.Sleep(tick)
	var now unix.Stat_t
	err := unix.Fstat(int(file.Fd()), &now)
	return seen{info: info}.same(now), err
}

// afterWrites waits for the writes to a file that are under way, so that a change is not decided on a
// half of one. Setting the rights a file has takes the lock that a write holds while it copies. A file of
// another user is not waited for. A store through a mapping takes no such lock.
func afterWrites(dir *os.File, name string) error {
	file, info, err := openFile(dir, name)
	if errors.Is(err, unix.ENOENT) {
		return nil
	}
	if err != nil {
		return err
	}
	if info.Uid == uint32(os.Geteuid()) {
		err = unix.Fchmod(int(file.Fd()), uint32(info.Mode)&0o7777)
	}
	return errors.Join(err, file.Close())
}

// window keeps a part of what is written to it.
type window struct {
	skip, room uint64
	kept       []byte
}

func (w *window) Write(b []byte) (int, error) {
	n := len(b)
	skipped := min(w.skip, uint64(len(b)))
	w.skip -= skipped
	b = b[skipped:]
	take := min(w.room, uint64(len(b)))
	w.room -= take
	w.kept = append(w.kept, b[:take]...)
	return n, nil
}

// Read reads a file or a part of it.
func (f *Files) Read(action *filesv1alpha1.Read) (*filesv1alpha1.ReadEnd, error) {
	most := action.GetMaxBytes()
	if most > MaxContent {
		return nil, failed(filesv1alpha1.FailureReason_FAILURE_REASON_TOO_LARGE, "at most %d bytes are read at once", MaxContent)
	}
	if most == 0 {
		most = MaxContent
	}
	p, err := f.find(action.GetPath())
	if err != nil {
		return nil, err
	}
	if len(p.parts) == 0 {
		return nil, failed(filesv1alpha1.FailureReason_FAILURE_REASON_WRONG_TYPE, "%s is a folder", p)
	}
	dir, err := p.open(false, false)
	if err != nil {
		return nil, failure(p.String(), err)
	}
	defer dir.Close()
	s, content, err := readFile(dir, p.parts[len(p.parts)-1], action.GetOffset(), most)
	if err != nil {
		return nil, failure(p.String(), err)
	}
	return &filesv1alpha1.ReadEnd{Content: content, Digest: s.digest, Size: uint64(s.info.Size)}, nil
}

// Write brings a file from one digest to another. key is the action's, so that a write that comes again
// after a crash takes up what the first one left.
func (f *Files) Write(key string, action *filesv1alpha1.Write) (*filesv1alpha1.WriteEnd, error) {
	digest := sha256.Sum256(action.GetContent())
	if !bytes.Equal(digest[:], action.GetTo()) {
		return nil, InvalidError("`to` is not the digest of the content")
	}
	switch from := action.GetFrom().(type) {
	case *filesv1alpha1.Write_Digest:
	case *filesv1alpha1.Write_Absent:
		if !from.Absent {
			return nil, InvalidError("`absent` can only be true")
		}
	default:
		return nil, InvalidError("it is not said what has to be there now")
	}
	p, err := f.change(action.GetPath())
	if err != nil {
		return nil, err
	}
	end, err := p.write(key, action)
	return end, failure(p.String(), err)
}

func (p place) write(key string, action *filesv1alpha1.Write) (*filesv1alpha1.WriteEnd, error) {
	absent := action.GetAbsent()
	dir, err := p.open(false, absent)
	if errors.Is(err, unix.ENOENT) {
		return nil, otherContent(nil, "nothing is there")
	}
	if err != nil {
		return nil, err
	}
	defer dir.Close()
	name := p.parts[len(p.parts)-1]
	for range tries {
		if err := afterWrites(dir, name); err != nil {
			return nil, err
		}
		now, _, err := readFile(dir, name, 0, 0)
		there := !errors.Is(err, unix.ENOENT)
		if err != nil && there {
			return nil, err
		}
		if there && bytes.Equal(now.digest, action.GetTo()) {
			return &filesv1alpha1.WriteEnd{WasThere: true}, nil
		}
		if there == absent || (there && !bytes.Equal(now.digest, action.GetDigest())) {
			return nil, otherContent(now.digest, "the file is not at the content that was named")
		}
		put, err := replace(dir, name, ".adam-"+key, action.GetContent(), there, now)
		if put || err != nil {
			return &filesv1alpha1.WriteEnd{}, err
		}
		// It changed meanwhile, so what is there now decides.
	}
	return nil, failed(filesv1alpha1.FailureReason_FAILURE_REASON_UNSPECIFIED, "%s is being changed all the time", p)
}

// replace writes the content beside the file and brings it to its name in one step. It returns false when
// the file is not what it was any more.
func replace(dir *os.File, name, beside string, content []byte, there bool, was seen) (put bool, err error) {
	mode := uint32(0o666)
	if there {
		if mode = uint32(was.info.Mode) & 0o7777; mode&0o200 == 0 || was.info.Uid != uint32(os.Geteuid()) {
			return false, unix.EACCES
		}
	}
	at := int(dir.Fd())
	if err := unix.Unlinkat(at, beside, 0); err != nil && !errors.Is(err, unix.ENOENT) {
		return false, err
	}
	fd, err := unix.Openat(at, beside, unix.O_CREAT|unix.O_EXCL|unix.O_WRONLY|unix.O_NOFOLLOW|unix.O_CLOEXEC, mode&0o777)
	if err != nil {
		return false, err
	}
	file := os.NewFile(uintptr(fd), beside)
	defer func() {
		// The name is gone when it became the file's.
		if removed := unix.Unlinkat(at, beside, 0); removed != nil && !errors.Is(removed, unix.ENOENT) {
			err = errors.Join(err, removed)
		}
	}()
	if err := fill(file, content, there, mode, was); err != nil {
		return false, err
	}
	if !there {
		// A link fails where a rename would replace what came meanwhile.
		err := unix.Linkat(at, beside, at, name, 0)
		if errors.Is(err, unix.EEXIST) {
			return false, nil
		}
		if err != nil {
			return false, err
		}
		return true, syncFolder(dir)
	}
	now, err := look(dir, name)
	if errors.Is(err, unix.ENOENT) || (err == nil && !was.same(now)) {
		return false, nil
	}
	if err != nil {
		return false, err
	}
	if err := unix.Renameat(at, beside, at, name); err != nil {
		return false, err
	}
	return true, syncFolder(dir)
}

func fill(file *os.File, content []byte, there bool, mode uint32, was seen) error {
	defer file.Close()
	if _, err := file.Write(content); err != nil {
		return err
	}
	if there {
		// Changing the group takes away some rights, so the rights come after it.
		if err := unix.Fchown(int(file.Fd()), -1, int(was.info.Gid)); err != nil {
			return fmt.Errorf("keep the group: %w", err)
		}
		if err := unix.Fchmod(int(file.Fd()), mode); err != nil {
			return fmt.Errorf("keep the rights: %w", err)
		}
	}
	return file.Sync()
}

// Remove removes a file that has the digest that was seen.
func (f *Files) Remove(action *filesv1alpha1.Remove) (*filesv1alpha1.RemoveEnd, error) {
	p, err := f.change(action.GetPath())
	if err != nil {
		return nil, err
	}
	dir, err := p.open(false, false)
	if errors.Is(err, unix.ENOENT) {
		return &filesv1alpha1.RemoveEnd{WasGone: true}, nil
	}
	if err != nil {
		return nil, failure(p.String(), err)
	}
	defer dir.Close()
	name := p.parts[len(p.parts)-1]
	for range tries {
		if err := afterWrites(dir, name); err != nil {
			return nil, failure(p.String(), err)
		}
		now, _, err := readFile(dir, name, 0, 0)
		if errors.Is(err, unix.ENOENT) {
			return &filesv1alpha1.RemoveEnd{WasGone: true}, nil
		}
		if err != nil {
			return nil, failure(p.String(), err)
		}
		if !bytes.Equal(now.digest, action.GetDigest()) {
			return nil, otherContent(now.digest, "the file is not at the content that was named")
		}
		if info, err := look(dir, name); err != nil || !now.same(info) {
			continue
		}
		if err := unix.Unlinkat(int(dir.Fd()), name, 0); err != nil {
			return nil, failure(p.String(), err)
		}
		return &filesv1alpha1.RemoveEnd{}, failure(p.String(), syncFolder(dir))
	}
	return nil, failed(filesv1alpha1.FailureReason_FAILURE_REASON_UNSPECIFIED, "%s is being changed all the time", p)
}
