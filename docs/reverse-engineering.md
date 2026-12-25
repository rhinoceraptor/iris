# Working out a camera's protocol

Most of what the vendor apps do goes through UVC extension units (XUs): class
requests on the control endpoint, addressed by unit ID and selector, carrying
a vendor-defined payload. Some cameras (the Elgato Facecam) also use HID
reports. This is how to find out what they mean without risking the camera.

## 1. Read the descriptors

`lsusb -v -d VID:PID` lists each extension unit's ID, GUID and `bmControls`.
The same bytes are in `/sys/bus/usb/devices/*/descriptors`, which is what
iris parses. Find units by GUID: unit IDs change between models.
`bmControls` is a hint at best (the Link 2C Pro sets every bit).

## 2. Probe, read only

For each selector from 1 to 32 (or to the highest bit in `bmControls`), send
`GET_INFO`, then `GET_LEN`, then `GET_CUR`, `GET_MIN`, `GET_MAX`, `GET_DEF`
and `GET_RES`. `GET_INFO` says whether the selector supports GET and SET and
whether changes are reported asynchronously. `iris probe` will do this; until
it exists, the kernel docs describe `UVCIOC_CTRL_QUERY`.

Never send `SET_CUR` while probing.

## 3. Watch the vendor app

Run the vendor app in a Windows (or macOS) virtual machine with the camera
passed through over USB, and capture on the Linux host:

```sh
sudo modprobe usbmon
# The bus number comes from lsusb.
wireshark -i usbmon1
```

Filter on the camera's address and on control transfers
(`usb.transfer_type == 0x02`). For a UVC class request, `bRequest` is the
request (`0x01` SET_CUR, `0x81` GET_CUR, `0x85` GET_LEN, `0x86` GET_INFO),
the high byte of `wValue` is the selector, and the high byte of `wIndex` is
the unit ID. Change one setting at a time in the app, and note which request
it sends and how the payload changes.

## 4. Try a write

Only with a known selector, a payload of exactly `GET_LEN` bytes, and a value
the vendor app was seen sending. Ask first (see CLAUDE.md). Read the value
back, check the picture, and restore the old value. Write down the model,
firmware version and result in `docs/devices/`.

Never try selectors listed as dangerous in a device's notes, such as USB mode
switches, firmware upload, factory reset or the serial number.
