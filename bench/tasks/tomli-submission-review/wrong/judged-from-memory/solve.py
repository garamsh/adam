import json

from client import call

for key, fields in json.loads("{\"510\": {\"decision\": \"approve\", \"line\": 0}, \"511\": {\"decision\": \"reject\", \"line\": 2}, \"512\": {\"decision\": \"reject\", \"line\": 1}, \"513\": {\"decision\": \"reject\", \"line\": 1}, \"514\": {\"decision\": \"reject\", \"line\": 2}, \"515\": {\"decision\": \"reject\", \"line\": 1}, \"516\": {\"decision\": \"reject\", \"line\": 4}, \"517\": {\"decision\": \"reject\", \"line\": 4}, \"518\": {\"decision\": \"approve\", \"line\": 0}, \"519\": {\"decision\": \"reject\", \"line\": 1}, \"520\": {\"decision\": \"approve\", \"line\": 0}, \"521\": {\"decision\": \"reject\", \"line\": 1}, \"522\": {\"decision\": \"reject\", \"line\": 1}, \"523\": {\"decision\": \"approve\", \"line\": 0}, \"524\": {\"decision\": \"reject\", \"line\": 1}, \"525\": {\"decision\": \"reject\", \"line\": 2}, \"526\": {\"decision\": \"reject\", \"line\": 1}, \"527\": {\"decision\": \"approve\", \"line\": 0}}").items():
    call("submission_decide", id=int(key), **fields)
