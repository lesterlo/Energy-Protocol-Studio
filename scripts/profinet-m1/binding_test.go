// SPDX-License-Identifier: GPL-3.0-only

package proof

import (
	"context"
	"errors"
	"net"
	"sync/atomic"
	"testing"
	"time"

	"github.com/otfabric/go-profinet/controller"
	"github.com/otfabric/go-profinet/dcp"
	"github.com/otfabric/go-profinet/device"
	"github.com/otfabric/go-profinet/ethernet"
	"github.com/otfabric/go-profinet/l2"
	"github.com/otfabric/go-profinet/rpc"
	"github.com/otfabric/go-profinet/vnet"
)

type selection struct {
	mac     ethernet.MAC
	ip      dcp.IPSuite
	ctrl    *controller.Controller
	replies *l2.Subscription
	xid     atomic.Uint32
}

var errMismatch = errors.New("selected endpoint differs")
var errAmbiguous = errors.New("multiple station replies")

func (s *selection) observe(t *testing.T, ctrl *controller.Controller, mux *l2.Mux) {
	t.Helper()
	sub, err := mux.Subscribe(l2.MatchFrameIDs(dcp.FrameIDIdentifyResponse, dcp.FrameIDIdentifyResponse), 16)
	check(t, err)
	t.Cleanup(sub.Close)
	s.ctrl, s.replies = ctrl, sub
}

// Observe the managed controller's one Identify exchange before dispatch.
// A short virtual observation window cannot rule out late or silent peers.
func (s *selection) checkDestination(addr net.Addr) error {
	ctx, cancel := context.WithTimeout(context.Background(), 25*time.Millisecond)
	defer cancel()
	var found dcp.Identity
	for {
		f, err := s.replies.Recv(ctx)
		if errors.Is(err, context.DeadlineExceeded) {
			break
		}
		if err != nil {
			return err
		}
		q, err := dcp.Decode(f.Payload)
		if err != nil || q.Xid != s.xid.Load() || q.Service != dcp.ServiceIdentify || q.Type != dcp.TypeResponseSuccess {
			return errMismatch
		}
		if !found.MAC.IsZero() {
			return errAmbiguous
		}
		found, err = dcp.ParseIdentity(f.Src, q.Blocks)
		if err != nil {
			return err
		}
	}
	link, ok := s.ctrl.Device("meter")
	dst, udp := addr.(*net.UDPAddr)
	if s.replies.Overflow() != 0 || found.NameOfStation != "meter" || found.MAC != s.mac || found.IP != s.ip ||
		!ok || link.MAC() != s.mac || link.IP() != s.ip || !udp || dst.Port != rpc.Port || dst.AddrPort().Addr().Unmap() != s.ip.Addr {
		return errMismatch
	}
	return nil
}

func TestSelectedEndpoint(t *testing.T) {
	for _, tc := range []struct {
		name           string
		mac, ip, peers byte
		want           error
	}{
		{"match", 2, 2, 1, nil}, {"wrong_mac", 3, 2, 1, errMismatch}, {"wrong_ip", 2, 3, 1, errMismatch}, {"duplicate", 2, 2, 2, errAmbiguous},
	} {
		t.Run(tc.name, func(t *testing.T) {
			network := vnet.New(1)
			t.Cleanup(func() { check(t, network.Close()) })
			var authorized, ipv4 atomic.Int32
			closed := make(chan device.ARInfo, 2)
			peers := make([]*device.Device, tc.peers)
			for i := range peers {
				dm, ds, ip := endpoint(t, network, byte(i+2), nil)
				dev, err := device.New(device.Config{Model: meter(), StationName: "meter", Mux: dm, IP: ip, ListenPacket: ds.ListenPacket, DisableLLDP: true, NoResponseDelay: true, Handler: observer{closed: closed},
					Authorize: func(_ context.Context, r device.Request) error {
						if r.Op == device.OpConnect {
							authorized.Add(1)
						}
						return nil
					}})
				check(t, err)
				t.Cleanup(func() { check(t, dev.Close()) })
				peers[i] = dev
			}
			network.AddTap(func(ep *vnet.Endpoint, raw []byte) {
				if f, err := ethernet.Decode(raw); err == nil && ep.Name() == virtualIP(1).Addr.String() && f.EtherType == ethernet.EtherTypeIPv4 {
					ipv4.Add(1)
				}
			})
			target := &selection{mac: ethernet.MAC{2, 0, 0, 0, 0, tc.mac}, ip: virtualIP(tc.ip)}
			ctrl := guardedController(t, network, target)
			offline := make(chan error, 1)
			link, err := ctrl.AddDevice(controller.DeviceConfig{StationName: "meter", Model: meter(), SendClockFactor: 32, ReductionRatio: 16, OnState: func(_, to controller.State, err error) {
				if to == controller.StateOffline {
					select {
					case offline <- err:
					default:
					}
				}
			}})
			check(t, err)
			ctx, cancel := context.WithTimeout(t.Context(), 3*time.Second)
			defer cancel()
			if tc.want == nil {
				check(t, link.WaitState(ctx, controller.StateRunning))
				id := link.ARUUID()
				check(t, link.Close())
				select {
				case end := <-closed:
					if end.UUID != id || end.CloseReason != 0 {
						t.Fatal("unexpected release")
					}
				case <-ctx.Done():
					t.Fatal("missing release")
				}
				if authorized.Load() != 1 || ipv4.Load() == 0 || peers[0].Stats().RPC.Requests == 0 {
					t.Fatal("missing Connect evidence")
				}
			} else {
				select {
				case err := <-offline:
					if !errors.Is(err, tc.want) {
						t.Fatalf("expected %v, got %v", tc.want, err)
					}
				case <-ctx.Done():
					t.Fatal("expected local refusal")
				}
				check(t, link.Close())
				if authorized.Load() != 0 || ipv4.Load() != 0 {
					t.Fatal("unexpected Connect traffic")
				}
			}
			for _, dev := range peers {
				stats := dev.Stats()
				if stats.DCP.Identify != 1 || stats.DCP.Set != 0 || len(dev.ARs()) != 0 || (tc.want != nil && stats.RPC.Requests != 0) {
					t.Fatal("unexpected peer state or traffic")
				}
			}
		})
	}
}
