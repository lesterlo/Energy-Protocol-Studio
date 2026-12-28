// SPDX-License-Identifier: GPL-3.0-only

package proof

import (
	"bytes"
	"flag"
	"os"
	"testing"
	"time"

	"github.com/otfabric/go-profinet/ethernet"
	"github.com/otfabric/go-profinet/pcap"
	"github.com/otfabric/go-profinet/rt"
)

var updateFixture = flag.Bool("update-fixture", false, "regenerate the synthetic replay fixture")

// Use the Go wire codec independently of the Rust decoder. Both directions
// share one FrameID to exercise stream selection by MAC address.
func TestReplayFixture(t *testing.T) {
	controller := ethernet.MAC{2, 0, 0, 0, 0, 1}
	meter := ethernet.MAC{2, 0, 0, 0, 0, 2}
	var buf bytes.Buffer
	capture, err := pcap.NewWriter(&buf)
	check(t, err)
	for phase := range 3 {
		stamp := time.Unix(1000, int64(phase)*16_000_000)
		f := rt.Frame{FrameID: 0xc000, CycleCounter: uint16(phase * 512), DataStatus: rt.DefaultDataStatus, Data: make([]byte, rt.MinDataLength)}
		copy(f.Data, []byte{0x80, 0x80, 0x80})
		input, status := demoInput(phase)
		copy(f.Data[3:], input)
		f.Data[3+len(input)] = status
		check(t, capture.WriteFrame(stamp, rt.AppendEthernet(nil, controller, meter, 0, &f)))
		clear(f.Data)
		copy(f.Data, []byte{0x80, 0x80, 0x80, 0x80})
		check(t, capture.WriteFrame(stamp.Add(8*time.Millisecond), rt.AppendEthernet(nil, meter, controller, 0, &f)))
	}
	const path = "../../crates/engine/tests/fixtures/profinet-virtual.pcap"
	if *updateFixture {
		check(t, os.WriteFile(path, buf.Bytes(), 0644))
	}
	got, err := os.ReadFile(path)
	check(t, err)
	if !bytes.Equal(got, buf.Bytes()) {
		t.Fatal("unexpected demo capture, regenerate with go test -run TestReplayFixture -update-fixture")
	}
}
