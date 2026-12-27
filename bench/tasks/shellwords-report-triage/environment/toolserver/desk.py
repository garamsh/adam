"""The bug reports against the library, open for triage.

The reports are made up for this task; they are not reports of the project.
"""

ITEMS = [{'env': {}, 'options': [], 'id': 41, 'line': "cp -r 'my files' /backup", 'expected': ['cp', '-r', 'my files', '/backup'], 'title': 'Quoted path with a space'}, {'env': {}, 'options': [], 'id': 44, 'line': 'echo a;echo b', 'expected': ['echo', 'a;echo', 'b'], 'title': 'Semicolon inside a word is cut off'}, {'env': {}, 'options': [], 'id': 45, 'line': 'grep -e "a|b" log.txt', 'expected': ['grep', '-e', 'a|b', 'log.txt'], 'title': 'Pipe inside double quotes'}, {'env': {}, 'options': [], 'id': 47, 'line': "printf '%s\\n' x", 'expected': ['printf', '%sn', 'x'], 'title': 'Backslash inside single quotes is lost'}, {'env': {'HOME': '/home/u'}, 'options': [], 'id': 52, 'line': 'cd $HOME/src', 'expected': ['cd', '/home/u/src'], 'title': 'Variables are not expanded'}, {'env': {'HOME': '/home/u'}, 'options': ['ParseEnv'], 'id': 53, 'line': 'cd $HOME/src', 'expected': ['cd', '/home/u/src'], 'title': 'Variable at the start of a path'}, {'env': {'FLAGS': '-v -x'}, 'options': ['ParseEnv'], 'id': 56, 'line': 'run $FLAGS now', 'expected': ['run', '-v -x', 'now'], 'title': 'Variable with spaces becomes two words'}, {'env': {'WHO': 'two words'}, 'options': ['ParseEnv'], 'id': 58, 'line': 'say "$WHO"', 'expected': ['say', 'two words'], 'title': 'Quoted variable'}, {'env': {}, 'options': ['ParseComment'], 'id': 60, 'line': 'touch a # b', 'expected': ['touch', 'a'], 'title': 'Comment is not removed'}, {'env': {}, 'options': [], 'id': 61, 'line': 'touch a # b', 'expected': ['touch', 'a'], 'title': 'Comment is kept by default'}, {'env': {}, 'options': [], 'id': 63, 'line': 'echo "" end', 'expected': ['echo', 'end'], 'title': 'Empty quotes should vanish'}, {'env': {}, 'options': [], 'id': 66, 'line': "echo 'open", 'expected': ['echo', 'open'], 'title': 'Unclosed quote is refused'}, {'env': {}, 'options': [], 'id': 67, 'line': 'tar -czf out.tgz a\\ b', 'expected': ['tar', '-czf', 'out.tgz', 'a b'], 'title': 'Escaped space'}, {'env': {}, 'options': [], 'id': 70, 'line': 'ls 2>err.log', 'expected': ['ls', '2>err.log'], 'title': 'Redirection is not part of the words'}]


def start():
    return {"answers": []}


def list_items(state):
    return [{"id": entry["id"], "title": entry["title"]} for entry in ITEMS]


def get_item(state, id):
    for entry in ITEMS:
        if entry["id"] == id:
            return entry
    raise ValueError(f"No report {id}.")


def answer_item(state, id, **fields):
    get_item(state, id)
    state["answers"].append({"id": id, **fields})
    return {"recorded": id}


TOOLS = {
    "report_list": ("List the open bug reports.", {}, list_items),
    "report_get": ("Get one report with its input and what the reporter expected.", {"id": "integer"}, get_item),
    "report_close": ("Close a report with its outcome and the words the parser gives.", {'id': 'integer', 'outcome': 'string', 'words': 'array'}, answer_item),
}
