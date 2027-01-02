// SPDX-License-Identifier: MIT
pragma solidity 0.8.30;

import {Ownable} from "@openzeppelin/contracts/access/Ownable.sol";
import {Hashes} from "@openzeppelin/contracts/utils/cryptography/Hashes.sol";
import {Test} from "forge-std/Test.sol";
import {CharityRegistry} from "../src/CharityRegistry.sol";

contract CharityRegistryTest is Test {
    CharityRegistry registry;

    address owner = makeAddr("owner");
    address publisher = makeAddr("publisher");
    address stranger = makeAddr("stranger");

    bytes16 constant ORG = 0xd90f3752ce96479c961ed5e09ea38993;
    bytes16 constant OTHER_ORG = 0x11111111111111111111111111111111;
    uint32 constant DECEMBER = 202612;
    bytes32 constant ROOT = keccak256("root");

    function setUp() public {
        registry = new CharityRegistry(owner, publisher);
    }

    function _anchor(bytes16 org, uint32 period, bytes32 root) internal {
        vm.prank(publisher);
        registry.anchor(org, period, root);
    }

    // --- Publishing ---------------------------------------------------------

    function test_PublisherAnchorsAMonth() public {
        vm.warp(1_800_000_000);
        vm.expectEmit(address(registry));
        emit CharityRegistry.Anchored(ORG, DECEMBER, ROOT);
        _anchor(ORG, DECEMBER, ROOT);

        CharityRegistry.Anchor memory a = registry.getAnchor(ORG, DECEMBER);
        assertEq(a.root, ROOT);
        assertEq(a.anchoredAt, 1_800_000_000);
    }

    function test_UnpublishedMonthIsEmpty() public view {
        CharityRegistry.Anchor memory a = registry.getAnchor(ORG, DECEMBER);
        assertEq(a.root, bytes32(0));
        assertEq(a.anchoredAt, 0);
    }

    function testFuzz_OnlyThePublisherAnchors(address caller) public {
        vm.assume(caller != publisher);
        vm.expectRevert(abi.encodeWithSelector(CharityRegistry.NotPublisher.selector, caller));
        vm.prank(caller);
        registry.anchor(ORG, DECEMBER, ROOT);
    }

    function testFuzz_AnAnchorCanNeverBeReplaced(bytes32 secondRoot) public {
        vm.assume(secondRoot != bytes32(0));
        _anchor(ORG, DECEMBER, ROOT);

        vm.expectRevert(abi.encodeWithSelector(CharityRegistry.AlreadyAnchored.selector, ORG, DECEMBER));
        _anchor(ORG, DECEMBER, secondRoot);
        assertEq(registry.getAnchor(ORG, DECEMBER).root, ROOT);
    }

    function test_OrganisationsAndMonthsAreSeparate() public {
        _anchor(ORG, DECEMBER, ROOT);
        _anchor(ORG, 202701, keccak256("january"));
        _anchor(OTHER_ORG, DECEMBER, keccak256("other"));

        assertEq(registry.getAnchor(ORG, DECEMBER).root, ROOT);
        assertEq(registry.getAnchor(ORG, 202701).root, keccak256("january"));
        assertEq(registry.getAnchor(OTHER_ORG, DECEMBER).root, keccak256("other"));
    }

    function test_RejectsEmptyInput() public {
        vm.expectRevert(CharityRegistry.EmptyRoot.selector);
        _anchor(ORG, DECEMBER, bytes32(0));
        vm.expectRevert(CharityRegistry.InvalidOrganisation.selector);
        _anchor(bytes16(0), DECEMBER, ROOT);
    }

    function test_RejectsMonthsThatDoNotExist() public {
        uint32[7] memory bad = [uint32(0), 202600, 202613, 199912, 2026, 20261201, type(uint32).max];
        for (uint256 i = 0; i < bad.length; i++) {
            vm.expectRevert(abi.encodeWithSelector(CharityRegistry.InvalidPeriod.selector, bad[i]));
            _anchor(ORG, bad[i], ROOT);
        }
    }

    function testFuzz_AcceptsEveryRealMonth(uint32 year, uint32 month) public {
        uint32 period = uint32(bound(year, 2000, 9999)) * 100 + uint32(bound(month, 1, 12));
        _anchor(ORG, period, ROOT);
        assertEq(registry.getAnchor(ORG, period).root, ROOT);
    }

    // --- Verifying ----------------------------------------------------------

    /// Three records:      root
    ///                    /    \
    ///                  ab      c
    ///                 /  \
    ///                a    b
    function _threeRecords() internal view returns (bytes32[3] memory records, bytes32 ab, bytes32 root) {
        records = [keccak256("record a"), keccak256("record b"), keccak256("record c")];
        ab = Hashes.commutativeKeccak256(registry.leafOf(records[0]), registry.leafOf(records[1]));
        root = Hashes.commutativeKeccak256(ab, registry.leafOf(records[2]));
    }

    function test_VerifiesRecordsInAPublishedMonth() public {
        (bytes32[3] memory records, bytes32 ab, bytes32 root) = _threeRecords();
        _anchor(ORG, DECEMBER, root);

        bytes32[] memory proofA = new bytes32[](2);
        proofA[0] = registry.leafOf(records[1]);
        proofA[1] = registry.leafOf(records[2]);
        assertTrue(registry.verify(ORG, DECEMBER, records[0], proofA));

        bytes32[] memory proofC = new bytes32[](1);
        proofC[0] = ab;
        assertTrue(registry.verify(ORG, DECEMBER, records[2], proofC));

        // The same proof means nothing for another month or organisation.
        assertFalse(registry.verify(ORG, 202701, records[2], proofC));
        assertFalse(registry.verify(OTHER_ORG, DECEMBER, records[2], proofC));
    }

    function test_AMonthWithOneRecordNeedsNoProof() public {
        bytes32 record = keccak256("only record");
        _anchor(ORG, DECEMBER, registry.leafOf(record));
        assertTrue(registry.verify(ORG, DECEMBER, record, new bytes32[](0)));
    }

    function testFuzz_AChangedRecordFails(bytes32 changed) public {
        (bytes32[3] memory records, bytes32 ab, bytes32 root) = _threeRecords();
        vm.assume(changed != records[2]);
        _anchor(ORG, DECEMBER, root);

        bytes32[] memory proof = new bytes32[](1);
        proof[0] = ab;
        assertFalse(registry.verify(ORG, DECEMBER, changed, proof));
    }

    function test_AnInnerNodeIsNotARecord() public {
        (bytes32[3] memory records, bytes32 ab, bytes32 root) = _threeRecords();
        _anchor(ORG, DECEMBER, root);

        bytes32[] memory proof = new bytes32[](1);
        proof[0] = registry.leafOf(records[2]);
        assertFalse(registry.verify(ORG, DECEMBER, ab, proof));
        assertFalse(registry.verify(ORG, DECEMBER, root, new bytes32[](0)));
    }

    function testFuzz_NothingVerifiesInAnUnpublishedMonth(bytes32 record, bytes32[] calldata proof) public view {
        assertFalse(registry.verify(ORG, DECEMBER, record, proof));
    }

    /// A fixed value the Rust backend must reproduce exactly.
    function test_LeafFormat() public view {
        bytes32 record = bytes32(uint256(1));
        assertEq(registry.leafOf(record), keccak256(bytes.concat(hex"00", record)));
    }

    // --- Ownership ----------------------------------------------------------

    function test_OwnerReplacesThePublisher() public {
        address replacement = makeAddr("replacement");
        vm.expectEmit(address(registry));
        emit CharityRegistry.PublisherChanged(publisher, replacement);
        vm.prank(owner);
        registry.setPublisher(replacement);

        vm.expectRevert(abi.encodeWithSelector(CharityRegistry.NotPublisher.selector, publisher));
        _anchor(ORG, DECEMBER, ROOT);
        vm.prank(replacement);
        registry.anchor(ORG, DECEMBER, ROOT);
    }

    function test_OwnerCanStopPublishing() public {
        vm.prank(owner);
        registry.setPublisher(address(0));
        vm.expectRevert(abi.encodeWithSelector(CharityRegistry.NotPublisher.selector, publisher));
        _anchor(ORG, DECEMBER, ROOT);
    }

    function testFuzz_OnlyTheOwnerReplacesThePublisher(address caller) public {
        vm.assume(caller != owner);
        vm.expectRevert(abi.encodeWithSelector(Ownable.OwnableUnauthorizedAccount.selector, caller));
        vm.prank(caller);
        registry.setPublisher(caller);
    }

    function test_TheOwnerCannotPublish() public {
        vm.expectRevert(abi.encodeWithSelector(CharityRegistry.NotPublisher.selector, owner));
        vm.prank(owner);
        registry.anchor(ORG, DECEMBER, ROOT);
    }

    function test_OwnershipTransferMustBeAccepted() public {
        vm.prank(owner);
        registry.transferOwnership(stranger);
        assertEq(registry.owner(), owner);
        vm.prank(stranger);
        registry.acceptOwnership();
        assertEq(registry.owner(), stranger);
    }

    function test_OwnershipCannotBeRenounced() public {
        vm.expectRevert(CharityRegistry.RenounceDisabled.selector);
        vm.prank(owner);
        registry.renounceOwnership();
        assertEq(registry.owner(), owner);
    }

    function test_CannotReceiveEther() public {
        vm.deal(stranger, 1 ether);
        vm.prank(stranger);
        (bool ok,) = address(registry).call{value: 1 ether}("");
        assertFalse(ok);
    }
}
