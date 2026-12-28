// SPDX-License-Identifier: GPL-3.0-only

package proof

import (
	"bytes"
	"context"
	"errors"
	"net"
	"strconv"
	"sync"
	"sync/atomic"
	"testing"
	"time"

	"github.com/otfabric/go-profinet"
	"github.com/otfabric/go-profinet/controller"
	"github.com/otfabric/go-profinet/device"
	"github.com/otfabric/go-profinet/pnio"
	"github.com/otfabric/go-profinet/rpc"
	"github.com/otfabric/go-profinet/vnet"
)

// Observe the device's virtual UDP socket. Only the first Connect response is lost.
type lostConnectReply struct {
	net.PacketConn
	mu                sync.Mutex
	requests, replies [][]byte
}

func isConnect(p []byte, kind rpc.PacketType) bool {
	h, _, err := rpc.DecodeHeader(p)
	return err == nil && h.Type == kind && h.Iface == pnio.DeviceInterface &&
		h.OpNum == uint16(pnio.OpConnect) && h.Flags1&rpc.FlagFrag == 0
}

func (s *lostConnectReply) ReadFrom(p []byte) (int, net.Addr, error) {
	n, addr, err := s.PacketConn.ReadFrom(p)
	if err == nil && isConnect(p[:n], rpc.TypeRequest) {
		s.mu.Lock()
		s.requests = append(s.requests, bytes.Clone(p[:n]))
		s.mu.Unlock()
	}
	return n, addr, err
}

func (s *lostConnectReply) WriteTo(p []byte, addr net.Addr) (int, error) {
	if isConnect(p, rpc.TypeResponse) {
		s.mu.Lock()
		s.replies = append(s.replies, bytes.Clone(p))
		drop := len(s.replies) == 1
		s.mu.Unlock()
		if drop {
			return len(p), nil
		}
	}
	return s.PacketConn.WriteTo(p, addr)
}

// All controller sockets share one permission per explicit selection. Spend it
// before transmission, including on unsupported fragments and send errors.
type singleConnect struct {
	net.PacketConn
	spent  *atomic.Bool
	target *selection
}

var errRepeatConnect = errors.New("second Connect datagram blocked")

func (s *singleConnect) WriteTo(p []byte, addr net.Addr) (int, error) {
	h, _, err := rpc.DecodeHeader(p)
	if err != nil {
		s.spent.Store(true)
		return 0, err
	}
	if h.Type == rpc.TypeRequest && h.Iface == pnio.DeviceInterface && h.OpNum == uint16(pnio.OpConnect) {
		if s.spent.Swap(true) {
			return 0, errRepeatConnect
		}
		if h.Flags1&(rpc.FlagFrag|rpc.FlagLastFrag) != 0 || h.FragNum != 0 {
			return 0, profinet.ErrUnsupported
		}
		if s.target != nil {
			if err := s.target.checkDestination(addr); err != nil {
				return 0, err
			}
		}
	}
	return s.PacketConn.WriteTo(p, addr)
}

func TestFragmentedConnectDenied(t *testing.T) {
	network := vnet.New(1)
	t.Cleanup(func() { check(t, network.Close()) })
	mux, stack, _ := endpoint(t, network, 1, nil)
	socket, err := stack.ListenPacket(t.Context(), "udp4", ":0")
	check(t, err)
	t.Cleanup(func() { check(t, socket.Close()) })
	dst := &net.UDPAddr{IP: virtualIP(2).Addr.AsSlice(), Port: rpc.Port}
	for _, flags := range []byte{rpc.FlagFrag, rpc.FlagFrag | rpc.FlagLastFrag} {
		guard := singleConnect{PacketConn: socket, spent: new(atomic.Bool)}
		h := rpc.Header{Type: rpc.TypeRequest, Iface: pnio.DeviceInterface, OpNum: uint16(pnio.OpConnect), Flags1: flags}
		if _, err := guard.WriteTo(h.AppendTo(nil), dst); !errors.Is(err, profinet.ErrUnsupported) {
			t.Fatalf("expected unsupported fragment, got %v", err)
		}
		h.Flags1 = 0
		if _, err := guard.WriteTo(h.AppendTo(nil), dst); !errors.Is(err, errRepeatConnect) || mux.Stats().Sent != 0 {
			t.Fatalf("expected exhausted guard without transmission, got %v", err)
		}
	}
}

func guardedController(t *testing.T, network *vnet.Network, target *selection) *controller.Controller {
	t.Helper()
	mux, stack, _ := endpoint(t, network, 1, &attemptPort{blocked: make(chan struct{}, 1), target: target})
	var spent atomic.Bool
	ctrl, err := controller.New(controller.Config{
		StationName: "tester", Mux: mux, IgnoreHello: true,
		Allowed: &controller.Allowlist{Operations: []controller.Operation{controller.OpConnect, controller.OpPrmEnd}},
		ListenPacket: func(ctx context.Context, network, address string) (net.PacketConn, error) {
			conn, err := stack.ListenPacket(ctx, network, address)
			if err != nil {
				return nil, err
			}
			return &singleConnect{PacketConn: conn, spent: &spent, target: target}, nil
		},
	})
	check(t, err)
	t.Cleanup(func() { check(t, ctrl.Close()) })
	if target != nil {
		target.observe(t, ctrl, mux)
	}
	return ctrl
}

func TestLostConnectReply(t *testing.T) {
	t.Run("cached", func(t *testing.T) { lostReply(t, false) })
	t.Run("guarded", func(t *testing.T) { lostReply(t, true) })
}

func lostReply(t *testing.T, guarded bool) {
	network := vnet.New(1)
	t.Cleanup(func() { check(t, network.Close()) })
	dm, ds, ip := endpoint(t, network, 2, nil)
	peer := new(lostConnectReply)
	var authorizations atomic.Int32
	closed := make(chan device.ARInfo, 2)
	dev, err := device.New(device.Config{
		Model: meter(), StationName: "meter", Mux: dm, IP: ip,
		DisableLLDP: true, NoResponseDelay: true, Handler: observer{closed: closed},
		ListenPacket: func(ctx context.Context, network, address string) (net.PacketConn, error) {
			conn, err := ds.ListenPacket(ctx, network, address)
			if err != nil || address != ":"+strconv.Itoa(rpc.Port) {
				return conn, err
			}
			peer.PacketConn = conn
			return peer, nil
		},
		Authorize: func(_ context.Context, r device.Request) error {
			if r.Op == device.OpConnect && (authorizations.Add(1) != 1 || r.Replaces != nil) {
				return profinet.ErrRejected
			}
			return nil
		},
	})
	check(t, err)
	t.Cleanup(func() { check(t, dev.Close()) })
	cfg := controller.DeviceConfig{
		StationName: "meter", Model: meter(), SendClockFactor: 32, ReductionRatio: 16,
	}
	var ctrl *controller.Controller
	offline := make(chan error, 1)
	if guarded {
		ctrl = guardedController(t, network, nil)
		cfg.ActivityTimeout = time.Second // Shorten the virtual peer's pending association lifetime.
		cfg.OnState = func(_, to controller.State, err error) {
			if to == controller.StateOffline {
				select {
				case offline <- err:
				default:
				}
			}
		}
	} else {
		ctrl, _ = newController(t, network)
	}
	start := time.Now()
	link, err := ctrl.AddDevice(cfg)
	check(t, err)
	ctx, cancel := context.WithTimeout(t.Context(), 3*time.Second)
	defer cancel()
	wantPackets := 2
	wantReason := pnio.AbortReason(0)
	if guarded {
		wantPackets, wantReason = 1, pnio.AbortCMITimeout
		select {
		case err := <-offline:
			if !errors.Is(err, errRepeatConnect) {
				t.Fatalf("expected blocked retransmission, got %v", err)
			}
		case <-ctx.Done():
			t.Fatal("missing local retry rejection")
		}
		stopping := time.Now()
		check(t, ctrl.Close())
		if state, _ := link.State(); state != controller.StateStopped || link.Stats().Connects != 0 || time.Since(stopping) > time.Second {
			t.Fatalf("unexpected local shutdown %v after %v", state, time.Since(stopping))
		}
		t.Logf("local stop after %v, Close took %v", time.Since(start), time.Since(stopping))
	} else {
		check(t, link.WaitState(ctx, controller.StateRunning))
	}
	ars := dev.ARs()
	if len(ars) != 1 {
		t.Fatalf("expected one peer association, got %d", len(ars))
	}
	if guarded {
		if ars[0].State != device.ARStateParameterizing {
			t.Fatalf("unexpected pending state %v", ars[0].State)
		}
	} else {
		if ars[0].UUID != link.ARUUID() || link.Stats().Connects != 1 {
			t.Fatal("expected one shared association")
		}
		check(t, link.Close())
	}
	select {
	case end := <-closed:
		if end.ID != ars[0].ID || end.UUID != ars[0].UUID || end.CloseReason != wantReason || len(dev.ARs()) != 0 {
			t.Fatalf("unexpected device close %+v", end)
		}
		t.Logf("peer closed after %v with reason %v", time.Since(start), end.CloseReason)
	case <-ctx.Done():
		t.Fatal("missing device close")
	}
	peer.mu.Lock()
	defer peer.mu.Unlock()
	for kind, pair := range map[string][][]byte{"request": peer.requests, "reply": peer.replies} {
		if len(pair) != wantPackets || (wantPackets == 2 && !bytes.Equal(pair[0], pair[1])) {
			t.Fatalf("expected %d identical Connect %s datagrams, observed %d", wantPackets, kind, len(pair))
		}
	}
	req, body, err := rpc.DecodeHeader(peer.requests[0])
	check(t, err)
	reply, _, err := rpc.DecodeHeader(peer.replies[0])
	check(t, err)
	_, blocks, err := pnio.DecodeNDRRequest(body, req.Order())
	check(t, err)
	connect, err := pnio.DecodeConnectRequest(blocks)
	check(t, err)
	if req.Activity != reply.Activity || req.SeqNum != reply.SeqNum || connect.AR.ARUUID != ars[0].UUID {
		t.Fatal("Connect request, reply and peer association disagree")
	}
	stats := dev.Stats()
	if stats.DCP.Identify != 1 || stats.DCP.Set != 0 || authorizations.Load() != 1 {
		t.Fatalf("got %d Identify, %d Set and %d Connect authorizations", stats.DCP.Identify, stats.DCP.Set, authorizations.Load())
	}
	if stats.RPC.Retransmits != uint64(wantPackets-1) || (guarded && stats.RPC.Requests != 1) {
		t.Fatalf("unexpected RPC counts %+v", stats.RPC)
	}
}
