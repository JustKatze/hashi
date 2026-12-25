"""FTP server for the integration tests: ftp_server.py ROOT MAX_CONNECTIONS_PER_IP"""

import sys

from pyftpdlib.authorizers import DummyAuthorizer
from pyftpdlib.handlers import FTPHandler
from pyftpdlib.servers import ThreadedFTPServer

authorizer = DummyAuthorizer()
authorizer.add_user("deploy", "secret", sys.argv[1], perm="elradfmwMT")


class Handler(FTPHandler):
    pass


Handler.authorizer = authorizer
server = ThreadedFTPServer(("127.0.0.1", 0), Handler)
server.max_cons_per_ip = int(sys.argv[2])
print(server.address[1], flush=True)
server.serve_forever()
