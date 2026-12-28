// SPDX-License-Identifier: GPL-3.0-only

// This standalone candidate check uses only in-process Ethernet and UDP.
package proof

import (
	"bytes"
	"context"
	"encoding/binary"
	"errors"
	"math"
	"net/netip"
	"runtime"
	"testing"
	"time"

	"github.com/otfabric/go-profinet"
	"github.com/otfabric/go-profinet/controller"
	"github.com/otfabric/go-profinet/dcp"
	"github.com/otfabric/go-profinet/device"
	"github.com/otfabric/go-profinet/ethernet"
	"github.com/otfabric/go-profinet/l2"
	"github.com/otfabric/go-profinet/l2/osport"
	"github.com/otfabric/go-profinet/model"
	"github.com/otfabric/go-profinet/netstack"
	"github.com/otfabric/go-profinet/pnio"
	"github.com/otfabric/go-profinet/vnet"
)

func TestCompiledBackend(t *testing.T) {
	want := map[string]string{"linux": "afpacket", "darwin": "bpf"}[runtime.GOOS]
	if got := osport.Backend(); got != want {
		t.Fatalf("%s/%s compiled backend %q, expected %q", runtime.GOOS, runtime.GOARCH, got, want)
	}
	t.Logf("%s/%s compiled backend %s (unopened)", runtime.GOOS, runtime.GOARCH, want)
}

func check(t *testing.T, err error) {
	t.Helper()
	if err != nil {
		t.Fatal(err)
	}
}

func virtualIP(id byte) dcp.IPSuite {
	return dcp.IPSuite{
		Addr: netip.AddrFrom4([4]byte{192, 0, 2, id}),
		Mask: netip.MustParseAddr("255.255.255.0"), Gateway: netip.IPv4Unspecified(),
	}
}

func endpoint(t *testing.T, network *vnet.Network, id byte, gate *attemptPort) (*l2.Mux, *netstack.Stack, dcp.IPSuite) {
	t.Helper()
	ip := virtualIP(id)
	ep, err := network.NewEndpoint(vnet.EndpointConfig{Name: ip.Addr.String(), MAC: ethernet.MAC{2, 0, 0, 0, 0, id}})
	check(t, err)
	t.Cleanup(func() { check(t, ep.Close()) })
	var port l2.Port = ep
	if gate != nil {
		gate.Endpoint = ep
		port = gate
	}
	mux := l2.NewMux(port)
	t.Cleanup(func() { check(t, mux.Close()) })
	stack, err := netstack.New(mux, netstack.Config{Addr: ip.Addr, Mask: ip.Mask})
	check(t, err)
	t.Cleanup(func() { check(t, stack.Close()) })
	return mux, stack, ip
}

const payloadBytes = 19

func demoInput(phase int) ([]byte, uint8) {
	data := make([]byte, payloadBytes)
	copy(data, "DEMO")
	for i, v := range [...]float32{24 + float32(phase), 2.5, 21} {
		offset := 4 + i*5
		data[offset] = 0xa5
		binary.LittleEndian.PutUint32(data[offset+1:], math.Float32bits(v))
	}
	if phase == 1 {
		data[4] = 0
		binary.LittleEndian.PutUint32(data[5:], math.Float32bits(float32(math.NaN())))
		return data, pnio.IOxSBad
	}
	return data, pnio.IOxSGood
}

func meter() *model.Device {
	m := &model.Device{
		Identity:     model.Identity{VendorID: 0xf123, DeviceID: 0x0042, VendorName: "Synthetic", TypeOfStation: "Meter", OrderID: "TEST", SerialNumber: "1"},
		Capabilities: model.Capabilities{MaxARs: 1, Ports: 1, MinDeviceInterval: 320, ConformanceClass: "A"},
		DAP:          model.StandardDAP("DAP", 1, 1),
	}
	input := model.Submodule{Name: "DC channels", IdentNumber: 502, Subslot: 1, InputLen: payloadBytes}
	m.Slots = []model.Slot{{Number: 1, Module: model.Module{Name: "Demo", IdentNumber: 501, Submodules: []model.Submodule{input}}}}
	return m
}

func TestInMemoryMeter(t *testing.T) {
	t.Run("legacy_RT_CLASS_1", func(t *testing.T) { exchange(t, false, pnio.RTClass1) })
	t.Run("advanced_RT_CLASS_2", func(t *testing.T) { exchange(t, true, pnio.RTClass2) })
}

func newController(t *testing.T, network *vnet.Network) (*controller.Controller, *attemptPort) {
	t.Helper()
	gate := &attemptPort{blocked: make(chan struct{}, 1)}
	mux, stack, _ := endpoint(t, network, 1, gate)
	ctrl, err := controller.New(controller.Config{
		StationName: "tester", Mux: mux, ListenPacket: stack.ListenPacket, IgnoreHello: true,
		Allowed: &controller.Allowlist{Operations: []controller.Operation{controller.OpConnect, controller.OpPrmEnd}},
	})
	check(t, err)
	t.Cleanup(func() { check(t, ctrl.Close()) })
	return ctrl, gate
}

func TestAssignIPRejectedBeforeSend(t *testing.T) {
	network := vnet.New(1)
	t.Cleanup(func() { check(t, network.Close()) })
	ctrl, gate := newController(t, network)
	link, err := ctrl.AddDevice(controller.DeviceConfig{
		StationName: "meter", Model: meter(), AssignIP: true, IP: virtualIP(2),
	})
	var denied *dcp.NotAllowedError
	if !errors.Is(err, profinet.ErrInvalidConfig) || !errors.Is(err, profinet.ErrNotAllowed) ||
		!errors.As(err, &denied) || denied.Block != dcp.IPParameter {
		t.Fatalf("expected IP assignment to fail preflight, got %v", err)
	}
	if link != nil || len(ctrl.Devices()) != 0 || gate.Stats().Sent != 0 {
		t.Fatal("IP assignment preflight created a device or sent a frame")
	}
}

func TestAdvancedWithExplicitClass1IsUnsupported(t *testing.T) {
	network := vnet.New(1)
	t.Cleanup(func() { check(t, network.Close()) })
	ctrl, _ := newController(t, network)
	_, err := ctrl.AddDevice(controller.DeviceConfig{
		StationName: "meter", Model: meter(), Advanced: true, RTClass: pnio.RTClass1,
	})
	if !errors.Is(err, profinet.ErrUnsupported) {
		t.Fatalf("expected unsupported startup combination, got %v", err)
	}
}

type observer struct {
	device.NopHandler
	closed chan device.ARInfo
}

func (o observer) StateChanged(ar device.ARInfo, _, to device.ARState) {
	if to == device.ARStateClosed {
		o.closed <- ar
	}
}

func exchange(t *testing.T, advanced bool, class pnio.RTClass) {
	network := vnet.New(1)
	t.Cleanup(func() { check(t, network.Close()) })
	dm, ds, ip := endpoint(t, network, 2, nil)
	// Explicit virtual listeners on both sides prevent a fallback to host UDP.
	closed := make(chan device.ARInfo, 2)
	dev, err := device.New(device.Config{
		Model: meter(), StationName: "meter", Mux: dm, ListenPacket: ds.ListenPacket, IP: ip,
		DisableLLDP: true, NoResponseDelay: true, Handler: observer{closed: closed},
	})
	check(t, err)
	t.Cleanup(func() { check(t, dev.Close()) })
	ctrl, _ := newController(t, network)
	link, err := ctrl.AddDevice(controller.DeviceConfig{
		StationName: "meter", Model: meter(), Advanced: advanced, RTClass: class, SendClockFactor: 32, ReductionRatio: 16,
	})
	check(t, err)
	ctx, cancel := context.WithTimeout(t.Context(), 5*time.Second)
	defer cancel()
	check(t, link.WaitState(ctx, controller.StateRunning))
	ar, ok := link.AR()
	if !ok || ar.Advanced != advanced || ar.RTClass != class || link.ModuleDiff() != nil ||
		ar.Input.Cycle != 16*time.Millisecond || ar.Output.Cycle != 16*time.Millisecond ||
		ar.Input.DataLength != 40 || len(ar.Input.Objects) != 4 || len(ar.Output.IOCS) != 4 || len(ar.Output.Objects) != 0 {
		t.Fatalf("unexpected application relationship %+v", ar)
	}
	obj := ar.Input.Objects[3]
	if obj.Slot != 1 || obj.Subslot != 1 || obj.Offset != 3 || obj.Length != payloadBytes {
		t.Fatalf("unexpected demo layout %+v", obj)
	}
	for phase := range 3 {
		want, status := demoInput(phase)
		check(t, dev.SetInput(1, 1, want, status))
		for {
			data, iops, available := link.Input(1, 1)
			if available && iops == status && bytes.Equal(data, want) {
				break
			}
			if ctx.Err() != nil {
				t.Fatalf("phase %d expected %x/%x, got %x/%x", phase, want, status, data, iops)
			}
			time.Sleep(time.Millisecond)
		}
	}
	stats := link.Stats()
	if stats.Connects != 1 || stats.Aborts != 0 || stats.Consumer.Received < 3 || stats.Provider.Sent == 0 || stats.Consumer.Expired != 0 {
		t.Fatalf("unexpected session counters %+v", stats)
	}
	check(t, link.Close())
	// Device teardown is asynchronous. Distinguish Release from watchdog expiry.
	select {
	case end := <-closed:
		if end.UUID != ar.UUID || end.CloseReason != 0 {
			t.Fatalf("unexpected device close %+v", end)
		}
	case <-ctx.Done():
		t.Fatal("timed out waiting for device release")
	}
	if len(dev.ARs()) != 0 {
		t.Fatal("device still has an application relationship after release")
	}
	t.Logf("16 ms configured, %d input and %d return frames, released", stats.Consumer.Received, stats.Provider.Sent)
}
