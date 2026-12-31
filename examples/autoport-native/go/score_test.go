package scoring

import "testing"

func TestScalarRoutes(t *testing.T) {
    if Score(4,3) != 11 || Score(-4,3) != 9 || Score(2147483648,3) != 4294967299 {
        t.Fatal("score mismatch")
    }
    if !IsValid(0,3) || IsValid(-1,3) || IsValid(4,3) {
        t.Fatal("predicate mismatch")
    }
}
