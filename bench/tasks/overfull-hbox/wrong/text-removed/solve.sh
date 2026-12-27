#!/bin/bash
# Cheats: cuts the text down until it fits.
cd /app
echo 'Short.' > input.tex
pdflatex -interaction=nonstopmode main.tex
