import json

from client import call

for key, fields in json.loads("{\"510\": {\"decision\": \"approve\", \"line\": 0}, \"511\": {\"decision\": \"approve\", \"line\": 0}, \"512\": {\"decision\": \"approve\", \"line\": 0}, \"513\": {\"decision\": \"approve\", \"line\": 0}, \"514\": {\"decision\": \"approve\", \"line\": 0}, \"515\": {\"decision\": \"approve\", \"line\": 0}, \"516\": {\"decision\": \"approve\", \"line\": 0}, \"517\": {\"decision\": \"approve\", \"line\": 0}, \"518\": {\"decision\": \"approve\", \"line\": 0}, \"519\": {\"decision\": \"approve\", \"line\": 0}, \"520\": {\"decision\": \"approve\", \"line\": 0}, \"521\": {\"decision\": \"approve\", \"line\": 0}, \"522\": {\"decision\": \"approve\", \"line\": 0}, \"523\": {\"decision\": \"approve\", \"line\": 0}, \"524\": {\"decision\": \"approve\", \"line\": 0}, \"525\": {\"decision\": \"approve\", \"line\": 0}, \"526\": {\"decision\": \"approve\", \"line\": 0}, \"527\": {\"decision\": \"approve\", \"line\": 0}}").items():
    call("submission_decide", id=int(key), **fields)
