"""Questions and answers both ways over one pair of streams, a line of JSON each.

The runner and the gate's container talk so over the container's input and output, so
that the container needs no file or folder of the host. When the other end is gone,
what waits for its answer fails.
"""

import json
import threading
from collections.abc import Callable
from typing import IO

from runner import RunnerError

Message = dict[str, object]
Answer = Callable[[Message], Message]


def read_line(stream: IO[bytes]) -> Message:
    """The next message; raises when the other end is gone or says something else."""
    line = stream.readline()
    if not line:
        raise RunnerError("the other end is gone")
    said = json.loads(line)
    if not isinstance(said, dict):
        raise RunnerError("not a message")
    return said


def write_line(stream: IO[bytes], message: Message) -> None:
    stream.write(json.dumps(message).encode() + b"\n")
    stream.flush()


class Wire:
    def __init__(self, reading: IO[bytes], writing: IO[bytes]) -> None:
        self.reading = reading
        self.writing = writing
        self.writes = threading.Lock()
        self.answered = threading.Condition()
        self.answers: dict[int, Message] = {}
        self.number = 0
        self.gone = False

    def send(self, message: Message) -> None:
        with self.writes:
            try:
                write_line(self.writing, message)
            except (OSError, ValueError) as error:
                raise RunnerError("the other end is gone") from error

    def ask(self, **asked: object) -> Message:
        """The other end's answer. Another thread has to be serving."""
        with self.answered:
            self.number += 1
            number = self.number
        self.send({"ask": number, **asked})
        with self.answered:
            self.answered.wait_for(lambda: number in self.answers or self.gone)
            answer = self.answers.pop(number, None)
        if answer is None:
            raise RunnerError("the other end is gone")
        if "error" in answer:
            raise RunnerError(str(answer["error"]))
        return answer

    def serve(self, answer: Answer) -> None:
        """Reads until the other end is gone, each of its questions in a thread."""
        try:
            while True:
                said = read_line(self.reading)
                if "ask" in said:
                    threading.Thread(
                        target=self.reply, args=(answer, said), daemon=True
                    ).start()
                    continue
                with self.answered:
                    self.answers[int(str(said["answer"]))] = said
                    self.answered.notify_all()
        except (RunnerError, OSError, ValueError, KeyError):
            return
        finally:
            with self.answered:
                self.gone = True
                self.answered.notify_all()

    def reply(self, answer: Answer, asked: Message) -> None:
        said: Message = {"error": "the question could not be answered"}
        try:
            said = answer(asked)
        except (RunnerError, OSError, KeyError, ValueError) as error:
            said = {"error": str(error)}
        finally:
            # Also after an error of a kind not thought of: the asker must not wait.
            self.send({"answer": asked["ask"], **said})
