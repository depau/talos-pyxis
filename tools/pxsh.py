import glob, os, serial, sys, time
# Run shell commands on the phone's USB serial console (ACM); prints each command's output.
# Fallback for when the RNDIS shell (pxn.sh) is unreachable. The shell has no controlling tty, so Ctrl-C
# only cancels typed input: never leave a quote open.


def is_phone(tty):
    dev = os.path.realpath(f'/sys/class/tty/{os.path.basename(tty)}/device/..')
    try:
        ids = [open(f'{dev}/{f}').read().strip() for f in ('idVendor', 'idProduct')]
    except OSError:
        return False
    return ids == ['18d1', '4ee7']


tty = next(t for t in sorted(glob.glob('/dev/ttyACM*')) if is_phone(t))
s = serial.Serial(tty, 115200, timeout=0.3)

def drain(sec):
    end, out = time.time() + sec, b''
    while time.time() < end:
        out += s.read(65536)
    return out

# abort whatever is running or half-typed (Ctrl-C also cancels an open quote in interactive ash), then
# turn echo off so the marker below only ever appears in output; the shell stays alive across calls
s.write(b'\x03'); drain(0.5)
s.write(b'\x03\n'); drain(0.8)
s.write(b'stty -echo; PS1=; PS2=; [ -e /dev ] || ln -s /dev2 /dev\n'); drain(0.8)
for c in sys.argv[1:]:
    s.write(c.encode() + b'\necho __PX""END__\n')
    out, end = b'', time.time() + float(os.environ.get('W', '20'))
    while time.time() < end and b'__PXEND__' not in out:
        out += s.read(65536)
    print(out.decode('utf-8', 'replace').split('__PXEND__', 1)[0].replace('\r\n', '\n').strip())
