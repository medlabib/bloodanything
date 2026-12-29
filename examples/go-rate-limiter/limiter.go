package ratelimiter

import "sync"

// TokenBucket is a thread-safe token bucket rate limiter (Phase 4 Go -> Blood + verify.spec demo).
type TokenBucket struct {
	mu      sync.Mutex
	tokens  int64
	cap     int64
	granted int64
}

func NewTokenBucket(cap int64) *TokenBucket {
	return &TokenBucket{tokens: cap, cap: cap, granted: 0}
}

func (b *TokenBucket) Allow() bool {
	b.mu.Lock()
	defer b.mu.Unlock()
	if b.tokens > 0 {
		b.tokens--
		b.granted++
		return true
	}
	return false
}

func (b *TokenBucket) Refill(n int64) int64 {
	b.mu.Lock()
	defer b.mu.Unlock()
	if n > 0 {
		b.tokens += n
		if b.tokens > b.cap {
			b.tokens = b.cap
		}
	}
	return b.tokens
}

func (b *TokenBucket) Tokens() int64 {
	b.mu.Lock()
	defer b.mu.Unlock()
	return b.tokens
}

// SimulateBucket executes a sequence of "allow" or "refill" commands deterministically.
func SimulateBucket(cap int64, ops []string) []int64 {
	b := NewTokenBucket(cap)
	out := make([]int64, 0, len(ops))
	for _, op := range ops {
		switch op {
		case "allow":
			if b.Allow() {
				out = append(out, 1)
			} else {
				out = append(out, 0)
			}
		case "refill":
			out = append(out, b.Refill(cap))
		default:
			out = append(out, b.Tokens())
		}
	}
	return out
}
