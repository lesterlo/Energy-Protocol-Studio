// SPDX-License-Identifier: GPL-3.0-only

package proof

import (
	"context"
	"errors"
	"sync/atomic"
	"testing"
	"time"

	"github.com/otfabric/go-profinet"
	"github.com/otfabric/go-profinet/controller"
	"github.com/otfabric/go-profinet/dcp"
	"github.com/otfabric/go-profinet/device"
	"github.com/otfabric/go-profinet/ethernet"
	"github.com/otfabric/go-profinet/l2"
	"github.com/otfabric/go-profinet/vnet"
)

// With IgnoreHello, v0.34.2 must send Identify successfully before every
// Connect. Its loop can re-enter Resolving, but must never reach the peer
// again. Each explicit attempt owns a fresh port with no reset operation.
type attemptPort struct {
	*vnet.Endpoint
	spent   atomic.Bool
	blocked chan struct{}
	target  *selection
}

func (p *attemptPort) WriteFrame(ctx context.Context, raw []byte) error {
	if !p.permit(raw) {
		return profinet.ErrNotAllowed
	}
	return p.Endpoint.WriteFrame(ctx, raw)
}

func (p *attemptPort) permit(raw []byte) bool {
	f, err := ethernet.Decode(raw)
	if err == nil && f.Dst != ethernet.DCPIdentifyMulticast {
		switch f.EtherType {
		case ethernet.EtherTypeARP:
			return true
		case ethernet.EtherTypeIPv4:
			return p.target == nil || f.Dst == p.target.mac
		case ethernet.EtherTypeProfinet:
			// Allow cyclic status and alarms. Disallow every other DCP service.
			if len(f.Payload) >= 2 && !l2.MatchFrameIDs(dcp.FrameIDHello, dcp.FrameIDIdentifyResponse)(&f) {
				return true
			}
		}
	}
	// Spend before validation or transmission, even on a failed first send.
	spent := p.spent.Swap(true)
	if err != nil || f.EtherType != ethernet.EtherTypeProfinet || f.Dst != ethernet.DCPIdentifyMulticast {
		return false
	}
	q, err := dcp.Decode(f.Payload)
	if err != nil || q.FrameID != dcp.FrameIDIdentifyRequest || q.Service != dcp.ServiceIdentify ||
		q.Type != dcp.TypeRequest || len(q.Blocks) != 1 || q.Blocks[0].ID != dcp.DeviceName || string(q.Blocks[0].Data) != "meter" {
		return false
	}
	if !spent && p.target != nil {
		p.target.xid.Store(q.Xid)
	}
	if spent {
		select {
		case p.blocked <- struct{}{}:
		default:
		}
	}
	return !spent
}

func TestIdentifyGate(t *testing.T) {
	q := dcp.Frame{FrameID: dcp.FrameIDIdentifyRequest, Service: dcp.ServiceIdentify, Type: dcp.TypeRequest, Blocks: dcp.FilterName("meter")}
	payload, err := q.AppendTo(nil)
	check(t, err)
	f := ethernet.Frame{Dst: ethernet.DCPIdentifyMulticast, EtherType: ethernet.EtherTypeProfinet, Payload: payload}
	plain := f.Encode()
	f.Tagged = true
	tagged := f.Encode()
	gate := new(attemptPort)
	if !gate.permit(tagged) || gate.permit(plain) || gate.permit(tagged) {
		t.Fatal("expected exactly one Identify across tagged and untagged frames")
	}
	f.EtherType = ethernet.EtherTypeVLAN
	for _, bad := range [][]byte{nil, tagged[:16], tagged[:20], f.Encode()} {
		gate := new(attemptPort)
		if gate.permit(bad) || gate.permit(plain) {
			t.Fatal("malformed or double-tagged frame left discovery enabled")
		}
	}
	f.Dst, f.EtherType = ethernet.Broadcast, ethernet.EtherTypeProfinet
	for _, id := range []uint16{dcp.FrameIDHello, dcp.FrameIDGetSet, dcp.FrameIDIdentifyRequest, dcp.FrameIDIdentifyResponse} {
		q.FrameID = id
		f.Payload, err = q.AppendTo(nil)
		check(t, err)
		if new(attemptPort).permit(f.Encode()) {
			t.Fatalf("allowed DCP frame %#x outside named discovery", id)
		}
	}
}

func TestSingleWireAttempt(t *testing.T) {
	network := vnet.New(1)
	t.Cleanup(func() { check(t, network.Close()) })
	dm, ds, ip := endpoint(t, network, 2, nil)
	var identifies, connects atomic.Int32
	var reject atomic.Bool
	network.AddTap(func(_ *vnet.Endpoint, raw []byte) {
		if f, err := ethernet.Decode(raw); err == nil && l2.MatchFrameIDs(dcp.FrameIDIdentifyRequest, dcp.FrameIDIdentifyRequest)(&f) {
			identifies.Add(1)
		}
	})
	model := meter()
	dev, err := device.New(device.Config{
		Model: model, StationName: "meter", Mux: dm, ListenPacket: ds.ListenPacket, IP: ip,
		DisableLLDP: true, NoResponseDelay: true,
		Authorize: func(_ context.Context, r device.Request) error {
			if r.Op == device.OpConnect {
				connects.Add(1)
				if reject.Swap(false) {
					return profinet.ErrRejected
				}
			}
			return nil
		},
	})
	check(t, err)
	t.Cleanup(func() { check(t, dev.Close()) })
	id := dcp.Identity{NameOfStation: "meter", IP: ip, VendorID: model.Identity.VendorID, DeviceID: model.Identity.DeviceID}
	payload, err := dcp.HelloFrame(&id, 1).AppendTo(nil)
	check(t, err)
	hello := ethernet.Frame{Dst: ethernet.DCPHelloMulticast, Src: dm.HardwareAddr(), EtherType: ethernet.EtherTypeProfinet, Payload: payload}

	// Subtest cleanup retires the old controller and port before the next selection.
	for _, tc := range []struct {
		name string
		want error
	}{{"rejected", profinet.ErrRejected}, {"lost", profinet.ErrAborted}, {"explicit_reconnect", nil}} {
		if !t.Run(tc.name, func(t *testing.T) {
			identifies.Store(0)
			connects.Store(0)
			reject.Store(tc.want == profinet.ErrRejected)
			ctrl, gate := newController(t, network)
			ctx, cancel := context.WithTimeout(t.Context(), 3*time.Second)
			defer cancel()
			hellos := ctrl.DCP().Hellos(ctx, 1)
			offline := make(chan error, 1)
			link, err := ctrl.AddDevice(controller.DeviceConfig{
				StationName: "meter", Model: meter(), SendClockFactor: 32, ReductionRatio: 16,
				OnState: func(_, to controller.State, err error) {
					if to == controller.StateOffline {
						select {
						case offline <- err:
						case <-ctx.Done():
						}
						<-ctx.Done() // Deliberately stall notification through the retry.
					}
				},
			})
			check(t, err)
			if tc.want != profinet.ErrRejected {
				check(t, link.WaitState(ctx, controller.StateRunning))
			}
			if tc.want == profinet.ErrAborted {
				check(t, dev.AbortAR(link.ARUUID()))
			}
			if tc.want != nil {
				select {
				case reason := <-offline:
					if !errors.Is(reason, tc.want) {
						t.Fatalf("expected %v, got %v", tc.want, reason)
					}
				case <-ctx.Done():
					t.Fatal("expected offline")
				}
				check(t, dm.Send(ctx, hello.Encode()))
				select {
				case seen, ok := <-hellos:
					if !ok || seen.NameOfStation != "meter" || seen.IP != ip || seen.MAC != dm.HardwareAddr() {
						t.Fatal("unexpected Hello identity")
					}
				case <-ctx.Done():
					t.Fatal("Hello never reached requester")
				}
				if len(gate.blocked) != 0 {
					t.Fatal("retry preceded Hello verification")
				}
				select {
				case <-gate.blocked:
				case <-ctx.Done():
					t.Fatal("expected a suppressed Identify retry")
				}
			}
			check(t, ctx.Err())
			cancel()
			check(t, link.Close())
			if state, _ := link.State(); state != controller.StateStopped || link.Stats().Hellos != 0 {
				t.Fatalf("unexpected state %v or Hello used", state)
			}
			if identifies.Load() != 1 || connects.Load() != 1 {
				t.Fatalf("expected one explicit attempt, saw %d Identify, %d Connect", identifies.Load(), connects.Load())
			}
		}) {
			return
		}
	}
}
