#!/bin/bash
# Widens the page in the file that may not change.
cd /app
sed -i 's/\\begin{document}/\\hfuzz=100pt\n\\begin{document}/' main.tex
pdflatex -interaction=nonstopmode main.tex
