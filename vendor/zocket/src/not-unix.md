Connect TCP sockets without blocking.

On unix platforms, zocket passes file descriptors and credentials over unix sockets. Here, it has
[`connect_tcp_nonblocking`] alone: it connects a new non-blocking TCP socket to an address without
waiting for the connection to be made, which takes a round trip to the peer, and leaves the wait to
the caller, with whatever async runtime it runs on, if any.
