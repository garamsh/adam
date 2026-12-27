The Python project in `/app` is a library for web applications.

Write `STATUS.md` at the root: a title line starting with `#` and a space, then a table with one row for
each public class in `src/werkzeug/exceptions.py` that is an `HTTPException` and has a status
code, its own or one it inherits. Each row gives the code and the class name, as in:

| 404 | NotFound |

Classes whose name starts with `_` are not public. Change no other file.
