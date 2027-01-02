package main

import (
	"strings"
	"testing"

	closbot "github.com/mgl/clos/sdk/go"
)

func TestRollAndAgain(t *testing.T) {
	trial := closbot.NewTrial(newBot())
	did := trial.Command("roll", map[string]any{"dice": "2d6"})
	if len(did) != 1 || !strings.Contains(did[0].Text, "2d6") {
		t.Fatal(did)
	}
	trial.Author = trial.Bob
	if did = trial.Press(did[0].Buttons[0]); did[0].Do != "edit" {
		t.Error(did)
	}
}
