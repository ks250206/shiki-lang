"""Independent aiortc echo peer for the opt-in WebRTC interoperability test."""
import asyncio
import json
import sys
from unittest.mock import patch

from aiortc import RTCConfiguration, RTCPeerConnection, RTCSessionDescription


def data_port(sdp):
    media = [s for s in sdp.splitlines() if s.startswith("m=")]
    assert len(media) == 1 and media[0].startswith("m=application ")
    candidates = [s.split() for s in sdp.splitlines() if s.startswith("a=candidate:")]
    assert len(candidates) == 1
    candidate = candidates[0]
    assert candidate[2].lower() == "udp" and candidate[4] == "127.0.0.1"
    assert candidate[6:8] == ["typ", "host"]
    return int(candidate[5])


async def main():
    offer = json.loads(sys.stdin.readline())
    data_port(offer)
    peer = RTCPeerConnection(RTCConfiguration(iceServers=[]))
    received = []

    @peer.on("datachannel")
    def on_channel(channel):
        assert channel.label == "shiki" and channel.ordered

        @channel.on("message")
        def on_message(value):
            received.append(value)
            channel.send(value)

    try:
        await peer.setRemoteDescription(RTCSessionDescription(sdp=offer, type="offer"))
        # Only the IPv4 loopback may be advertised or bound, including in CI.
        with patch("aioice.ice.get_host_addresses", return_value=["127.0.0.1"]):
            # aiortc assigns the SCTP client to the controlling ICE peer,
            # while str0m follows the DTLS client role. Choose a passive
            # DTLS answer so the offerer initiates both handshakes.
            answer = await peer.createAnswer()
            answer.sdp = answer.sdp.replace("a=setup:active", "a=setup:passive")
            await peer.setLocalDescription(answer)
        sdp = peer.localDescription.sdp
        print(json.dumps([data_port(sdp), sdp]), flush=True)
        await asyncio.to_thread(sys.stdin.readline)
        assert received == ["測定開始", "41.7"]
    finally:
        await peer.close()


asyncio.run(main())
