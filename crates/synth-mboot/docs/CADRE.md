# synth-mboot — frame

## Role

- **R1** `synth-mboot` installs a firmware on a device and puts a saved copy of its memory back, through the RAM stage of m-bootloader: a small program the device stores in its update area, then runs from its RAM.
- **R2** It copies the readable memory of the device before any write of a firmware, and resumes a write that stopped.

## Receives

- **R3** A job: a firmware package with the sum and the model its card gives; a copy to put back; or, to resume, what was being written and the copy made before.
- **R4** What the device answered when questioned, its messages, the time, the return of its port, the answer to each consent request, and the word that the copy is kept.

## Returns

- **R5** Messages to send, the next time to wake at, consent requests, the copy of the memory, progress, the end, and typed faults.
- **R6** With each fault, one of six states: nothing sent; stage interrupted, firmware whole; stage running, firmware whole; firmware partly written, stage running; device not returned; written, and another identity than the one awaited. The device reads a whole image before it erases: the firmware is whole until the last block of that reading is sent, partly written from then on. During a resumption the state is partly written from the start to the end.

## Knows

- **R7** The stage and its commands, the format of the firmware packages, the map of the memory of each admitted model, and the firmwares whose return to the maker's firmware is proven on a real device: a firmware to install is known by the sum of its package, a firmware in place by its identity.

## Does not know

- **R8** Ports, files, clocks, the network and the person: the host carries the messages, keeps the copy, gives the time and asks the consent.
- **R9** The protocols a card declares: they belong to `synth-core`.

## Refuses

- **R10** Before anything is sent: a package whose sum or model is not its card's or whose sum is not in the list; an installation from another firmware than the FM-1 015 of the maker; a return from a firmware that is neither the FM-1 015 nor known by its identity in the list; a copy to put back that does not hold the FM-1 015.
- **R11** Once the stage runs, before the memory is written: a chip on which no return is proven, a device whose unique id is absent, all zeros or all ones, a firmware that does not fit the memory of the model or would reach what the device keeps, a package the key of the chip does not open, a copy that comes from another device.
- **R12** Sending the stage without the first consent; writing the firmware without a copy whose CRC-32 is the device's, without the host's word that it is kept, or without the second consent.

## Invariants

- **R13** The same inputs give the same outputs.
- **R14** For the same package or copy and the same memory, its image is byte for byte the one of the web page of M-Flasher. The loader and the key area stay the device's; a copy put back brings its Bluetooth pairing with it.
- **R15** It sends only the questions of identity and information, the reads, the request of the memory's CRC-32, the update request and the blocks asked for; it reads only a device that has named itself as the stage.
- **R16** The first consent covers the two packages of the stage. It sends first the listed package when the identity in place carries a number of 900 or more, the plain one otherwise, and the other after 15 s of silence. After any other fault it starts no step again on its own.
- **R17** A device that names itself as a loader (`ota-…`) and does not answer the question of information is questioned for 15 s: the stage is silent there while it asks its blocks again. From the copy to the second consent, it questions the device every 30 s: the stage leaves after 5 min without a message.
- **R18** A resumption requires the stage running and the same device, takes the model and the kept areas from the copy made before, sends no stage, makes no copy, and asks the second consent.

## Cost

- **R19** The answer to a request of the device is ready in under 1 ms; the duration of an installation is the device's.
