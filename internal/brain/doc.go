// Package brain is the brain for LLM APIs as docs/architecture/brain.md describes it: the loop, the
// log that is its state, resuming, long conversations, the tools and what to do when something fails.
// It reaches the core and the model's API only through the interfaces it declares.
package brain
